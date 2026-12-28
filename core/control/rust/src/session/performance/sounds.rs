// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sound documents read through the Performance reader's node and section code.
//! `performance.cpp`'s loadSoundInto reads one part; the adapter gives that reader the
//! equivalent one-part document, without changing the Sound's files or weakening its checks.

use super::load::{self, Prepared};
use super::{bad, numeric, SoundSaved};
use crate::json::{self, Value};
use crate::session::budget::Sharing;
use crate::session::{ChangeKind, InputKind, Macro, Part, PartInput, PartSource, Session, TargetKind, Wire, WireOwner};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;

fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(entries.into_iter().map(|(name, value)| (name.to_owned(), value)).collect())
}
fn string(value: &str) -> Value {
    Value::String(value.to_owned())
}
fn number(value: impl ToString) -> Value {
    Value::Number(value.to_string())
}
fn constant(text: &str) -> Result<Value, String> {
    json::parse(text.as_bytes()).ok_or_else(|| "internal document default is invalid".to_owned())
}
fn replace_member(value: &Value, name: &str, replacement: Value) -> Value {
    let Value::Object(members) = value else { return value.clone() };
    let mut found = false;
    let mut out = Vec::with_capacity(members.len() + 1);
    for (key, old) in members {
        if key == name {
            found = true;
            out.push((key.clone(), replacement.clone()));
        } else {
            out.push((key.clone(), old.clone()));
        }
    }
    if !found {
        out.push((name.to_owned(), replacement));
    }
    Value::Object(out)
}

fn sound_info_from_bytes(bytes: &[u8], types: &[crate::files::item_types::ItemType]) -> Result<super::PerformanceInfo, String> {
    // library.cpp readInfo: the Sound's format, registered version, info and dependencies are all checked.
    let info = crate::files::info::read_info(bytes, "oscairn.sound", true, types)?;
    Ok(super::PerformanceInfo {
        id: info.id,
        name: info.name,
        description: info.description,
        tags: info.tags,
        color: info.color,
        revision: info.revision,
        parent: info.parent,
        hash: info.hash,
        origin: super::Origin { library: info.origin.library, item: info.origin.item, hash: info.origin.hash },
        unsaved: false,
    })
}

pub(in crate::session) fn sound_info(root: &Path, types: &[crate::files::item_types::ItemType]) -> Result<super::PerformanceInfo, String> {
    let file = root.join("sound.json");
    let bytes = oscairn_clap_host::state::read(&file, 4 * 1024 * 1024).map_err(|f| f.message)?;
    sound_info_from_bytes(&bytes, types)
}

fn remove_all(path: &Path) -> Result<(), String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    // fs::remove_all removes a stale file as well as a directory, and removes a symlink itself.
    let result = if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    result.map_err(|error| error.to_string())
}

pub(crate) fn next_free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let (mut base, mut n) = (name.to_owned(), 1u32);
    if let Some(space) = name.rfind(' ') {
        let digits = &name[space + 1..];
        if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) && name.len() - space <= 9 {
            base = name[..space].to_owned();
            n = digits.parse().unwrap_or(1);
        }
    }
    loop {
        n += 1;
        let next = format!("{base} {n}");
        if !taken(&next) {
            return next;
        }
    }
}

struct SoundControlMerge {
    old_names: BTreeMap<u32, String>,
    surviving: Vec<Macro>,
    arriving: Vec<Macro>,
    next_control: u32,
    dropped_macro_targets: BTreeMap<(u32, usize), String>,
}

/// The combined control graph, before any graph or part is changed (performance.cpp loadSoundInto).
fn prepare_sound_controls(
    controls: &[Macro],
    next_control: u32,
    part_id: u32,
    incoming: &[Macro],
) -> Result<SoundControlMerge, String> {
    let old_controls: BTreeSet<u32> = controls.iter().filter(|control| control.part == part_id).map(|control| control.id).collect();
    let old_names: BTreeMap<u32, String> = controls
        .iter()
        .filter(|control| old_controls.contains(&control.id))
        .map(|control| (control.id, control.name.clone()))
        .collect();
    let mut control_ids = BTreeMap::new();
    let mut next_id = next_control;
    for control in incoming {
        control_ids.insert(control.id, next_id);
        next_id += 1;
    }
    let mut arriving = Vec::with_capacity(incoming.len());
    for control in incoming {
        let mut control = control.clone();
        control.part = part_id;
        control.id = control_ids.get(&control.id).copied().ok_or_else(|| bad("unknown control ID"))?;
        for target in &mut control.targets {
            if target.kind == TargetKind::Macro {
                target.macro_id = control_ids.get(&target.macro_id).copied().ok_or_else(|| bad("control target of an unknown control"))?;
            }
        }
        arriving.push(control);
    }
    let mut surviving = Vec::new();
    let mut dropped_macro_targets = BTreeMap::new();
    for original in controls {
        if old_controls.contains(&original.id) {
            continue;
        }
        let mut control = original.clone();
        for (target_index, target) in control.targets.iter_mut().enumerate() {
            if target.kind != TargetKind::Macro || !old_controls.contains(&target.macro_id) {
                continue;
            }
            let name = old_names.get(&target.macro_id).cloned().unwrap_or_default();
            if let Some(same) = arriving.iter().find(|incoming| incoming.name == name) {
                target.macro_id = same.id;
            } else {
                dropped_macro_targets.insert((original.id, target_index), format!("{}: its target {name} is not in the Sound and was removed", control.name));
                target.macro_id = 0;
            }
        }
        surviving.push(control);
    }
    let mut all = surviving.clone();
    all.extend(arriving.iter().cloned());
    if super::super::controls::control_paths(&all) > super::super::controls::CONTROL_VISITS {
        return Err(bad("a control reaches other controls by more than 4096 paths"));
    }
    Ok(SoundControlMerge {
        old_names,
        surviving,
        arriving,
        next_control: next_id,
        dropped_macro_targets,
    })
}

impl Session {
    /// A Sound as the one-part Performance document the existing reader understands.
    /// Node keys, state folders and all Sound-owned sections stay as they were on disk.
    fn sound_performance(
        &self,
        d: &Value,
        target: &Part,
        bytes: &[u8],
        types: &[crate::files::item_types::ItemType],
    ) -> Result<Value, String> {
        load::fields(
            d,
            &["format", "version", "info", "libraries", "dependencies", "nodes", "wires", "part", "mappings", "controls", "assignments", "lock"],
        )?;
        if load::text(Some(load::field(d, "format")?))? != "oscairn.sound" || load::integer(load::field(d, "version")?, u32::MAX)? != 9 {
            return Err(bad("not a version 9 Sound"));
        }
        super::check_item_dependencies(d)?;
        load::fields(
            load::field(d, "info")?,
            &["id", "name", "description", "tags", "color", "revision", "parent", "hash", "origin"],
        )?;
        let info = sound_info_from_bytes(bytes, types)?;
        let sound_part = load::field(d, "part")?;
        load::fields(sound_part, &["chain", "splits", "groups"])?;
        let part_id = target.id;

        let mut wires = Vec::new();
        for wire in load::array(load::field(d, "wires")?, load::MAX_AUDIO_CONNECTIONS)? {
            load::fields(
                wire,
                &[
                    "kind", "owner", "from", "to", "fromPort", "toPort", "channels", "level", "pan", "mute", "solo", "zones", "send",
                    "split", "lane", "fader", "enabled", "part",
                ],
            )?;
            let owner = load::text(wire.member("owner")).unwrap_or_default();
            wires.push(if owner == "part" { replace_member(wire, "part", number(part_id)) } else { wire.clone() });
        }
        let mut controls = Vec::new();
        for control in load::array(load::field(d, "controls")?, 4096)? {
            load::fields(control, &["id", "part", "name", "value", "targets", "source", "morph"])?;
            // loadSoundInto accepts only parameter and control targets, not the Performance reader's part targets.
            for target in load::array(load::field(control, "targets")?, 256)? {
                let kind = load::text(Some(load::field(target, "kind")?))?;
                if kind != "parameter" && kind != "control" {
                    return Err(bad("a Sound's control targets only its own plugins and controls"));
                }
            }
            controls.push(replace_member(control, "part", number(part_id)));
        }
        let mut assignments = Vec::new();
        for assignment in load::array(load::field(d, "assignments")?, 4096)? {
            load::fields(assignment, &["control", "kind", "node", "param", "id", "part", "passes"])?;
            let kind = load::text(Some(load::field(assignment, "kind")?))?;
            if kind != "parameter" && kind != "control" {
                return Err(bad("a Sound's assignment plays its own plugins and controls"));
            }
            assignments.push(replace_member(assignment, "part", number(part_id)));
        }

        let kind = match target.input.kind {
            InputKind::Notes => "notes",
            InputKind::Audio => "audio",
            InputKind::Bus => "bus",
            InputKind::None => "none",
        };
        let input = object(vec![
            ("kind", string(kind)),
            ("port", number(target.input.port)),
            ("zones", constant("[]")?),
            ("devices", constant("[]")?),
            ("maxNotes", number(0)),
            ("reserve", number(0)),
            ("priority", number(0)),
            ("receive", constant("{}")?),
        ]);
        let from = object(vec![
            ("sound", string(&info.id)),
            ("revision", string(&info.revision)),
            ("name", string(&info.name)),
            ("modified", Value::Bool(false)),
        ]);
        let mut part = vec![
            ("id", number(part_id)),
            ("name", string(&info.name)),
            ("input", input),
            ("chain", load::field(sound_part, "chain")?.clone()),
            ("splits", load::field(sound_part, "splits")?.clone()),
            ("output", number(target.output)),
            ("level", number(1)),
            ("pan", number(0)),
            ("mute", Value::Bool(false)),
            ("solo", Value::Bool(false)),
            ("bus", number(0)),
            ("sends", constant("[]")?),
            ("midiOut", constant(r#"{"devices":[],"channel":0}"#)?),
            ("key", Value::Null),
            ("from", from),
        ];
        part.extend(sound_part.member("groups").map(|g| ("groups", g.clone())));
        let part = object(part);
        let key = self.key();
        let scale = (0..12).filter(|i| key.scale >> i & 1 != 0).map(number).collect();
        let key = object(vec![("root", number(key.root)), ("scale", Value::Array(scale))]);
        let (master_level, master_pan) = self.master();
        let master = object(vec![("level", number(numeric(master_level)?)), ("pan", number(numeric(master_pan)?))]);
        let clock = match self.clock_source() {
            crate::transport::ClockSource::Internal => "internal",
            crate::transport::ClockSource::MidiClock => "midi",
        };
        let transport = object(vec![
            ("tempo", number(numeric(self.shared.tempo.load(SeqCst))?)),
            ("clockSource", string(clock)),
        ]);
        let ports = |list: &[oscairn_engine_core::graph::Port]| {
            Value::Array(list.iter().map(|p| object(vec![("id", number(p.id)), ("channels", number(p.channels)), ("flags", number(0))])).collect())
        };
        let pads = json::parse(crate::rpc::pads_json(&self.pads).as_bytes()).ok_or_else(|| "internal pad map is invalid".to_owned())?;
        Ok(object(vec![
            ("format", string("oscairn.performance")),
            ("version", number(14)),
            ("info", load::field(d, "info")?.clone()),
            ("libraries", load::field(d, "libraries")?.clone()),
            ("dependencies", load::field(d, "dependencies")?.clone()),
            ("transport", transport),
            ("audioInputs", ports(self.graph.input_ports())),
            ("audioOutputs", ports(self.graph.output_ports())),
            ("nodes", load::field(d, "nodes")?.clone()),
            ("wires", Value::Array(wires)),
            ("parts", Value::Array(vec![part])),
            ("mappings", load::field(d, "mappings")?.clone()),
            ("pads", pads),
            ("key", key),
            ("master", master),
            ("scenes", constant("[]")?),
            ("sceneUntouched", constant("[]")?),
            ("scene", number(0)),
            ("controls", Value::Array(controls)),
            ("assignments", Value::Array(assignments)),
            ("lock", load::field(d, "lock")?.clone()),
        ]))
    }

    /// The Sound in the folder `root` as a one-part Performance document, `target` its part; and the folder, canonical.
    fn sound_document(&mut self, root: &Path, target: &Part) -> Result<(PathBuf, Value), String> {
        let root = std::fs::canonicalize(root)
            .map_err(|e| oscairn_clap_host::state::std_fs_error("canonical", &e, &[root, Path::new("")]).message)?;
        super::validate_tree(&root)?;
        let file = root.join("sound.json");
        let bytes = oscairn_clap_host::state::read(&file, 4 * 1024 * 1024).map_err(|f| f.message)?;
        if let Some(error) = json::preflight(&bytes, 32) {
            return Err(bad(error));
        }
        let doc = json::parse(&bytes).ok_or_else(|| bad("invalid JSON"))?;
        let types = self.library()?.types.clone();
        let performance = self.sound_performance(&doc, target, &bytes, &types)?;
        Ok((root, performance))
    }

    /// Read a Sound's nodes and its one part beside the playing graph, without taking over instances.
    pub(super) fn read_sound(&mut self, root: &Path, part_id: u32) -> Result<Prepared, String> {
        let target = self.find_part(part_id)?.clone();
        let (root, performance) = self.sound_document(root, &target)?;
        let prepared = self.read_value(&root, &mut [], false, &Sharing { share: Self::shares_parts(), ..Sharing::default() }, true, performance);
        // A plugin it was to join is its engine's first node now, though the Sound was not read.
        let prepared = prepared.inspect_err(|_| self.unstage())?;
        // A Performance opens with a silent stand-in where a saved state does not load (#331); a Sound does not load, and
        // the part keeps what it plays (performance.cpp's addNodes).
        for (id, node) in prepared.next.nodes() {
            let why = node.host.failure();
            if load::stands_in_for_its_state(&why) {
                self.unstage();
                return Err(bad(format!("cannot restore {}: {why}", prepared.names.get(&id).map_or("", String::as_str))));
            }
        }
        Ok(prepared)
    }
    /// The graph as it is played, no edit left waiting: only nodes of a Sound not loaded, or an engine's lead, were staged.
    fn unstage(&mut self) {
        if self.staged {
            let _ = self.graph.commit(false);
            self.staged = false;
        }
    }
    fn merge_sound(&mut self, part_id: u32, mut p: Prepared) -> Result<Vec<String>, String> {
        self.performance.notices = std::mem::take(&mut p.notices); // this Sound's notices replace the last load's
        let old_part = self.find_part(part_id)?.clone();
        // Check the existing and incoming controls together before restoring a node or changing a part.
        // The C++ numbers the Sound's controls when it parses them and does not take the numbers back on a
        // later failure (performance.cpp loadSoundInto), so a refusal from here on still uses them.
        let control_merge = match prepare_sound_controls(&self.controls.list, self.controls.next, part_id, &p.sections.macros) {
            Ok(merge) => merge,
            Err(error) => {
                self.controls.next = self.controls.next.saturating_add(u32::try_from(p.sections.macros.len()).unwrap_or(u32::MAX));
                return Err(error);
            }
        };
        let old_nodes = super::super::controls::part_nodes(&old_part);
        let mut sound_part = p.parts.first().cloned().ok_or_else(|| bad("a Sound has no part"))?;
        // A group's knobs are the Sound's controls, which have other IDs here (prepare_sound_controls, in the same order).
        let ids: BTreeMap<u32, u32> = p.sections.macros.iter().map(|m| m.id).zip(control_merge.arriving.iter().map(|m| m.id)).collect();
        for knob in sound_part.groups.iter_mut().flat_map(|g| &mut g.knobs) {
            *knob = ids.get(knob).copied().unwrap_or(0);
        }
        let info = p.info.clone();
        let incoming_wires = std::mem::take(&mut p.wires);
        let sections = std::mem::take(&mut p.sections);
        let mappings = p.next.mappings();
        let incoming: Vec<_> = p.next.nodes().map(|(id, node)| (id, node.clone())).collect();
        if incoming.iter().any(|(id, _)| self.graph.contains(*id)) {
            return Err(bad("a node ID is already in use while loading a Sound"));
        }
        let mut added = Vec::new();
        for (id, hosted) in incoming {
            self.graph.restore(id, hosted).map_err(|r| r.0.to_owned())?;
            added.push(id);
            let base = p.names.get(&id).cloned().unwrap_or_default();
            let name = next_free_name(&base, |candidate| self.nodes.values().any(|name| name == candidate));
            self.nodes.insert(id, name);
            if let Some(role) = p.roles.get(&id) {
                self.roles.insert(id, role.clone());
            }
            if let Some(choices) = p.item_choices.get(&id) {
                self.item_choices.insert(id, choices.clone());
            }
            if let Some(mode) = p.off_modes.get(&id) {
                self.off_modes.insert(id, *mode);
            }
            if p.disabled.contains(&id) {
                self.disabled.insert(id);
            }
            if let Some(node) = self.graph.node(id) {
                let values: Vec<_> = node
                    .host
                    .parameters(|ps| ps.iter().map(|q| ((id, q.id), node.host.parameter_value(q.id))).collect());
                self.observed.extend(values);
            }
            if let Some(&bytes) = p.grown.get(&id) {
                self.budget.loaded_bytes.insert(id, bytes);
            }
            // Each plugin it adds is held to the budget beside the part's old ones, as add_instance's; not a sound of an engine
            // that plays here already, nor a stand-in.
            if self.graph.node(id).is_some_and(|x| x.host.context().is_none() && x.host.failure().is_empty()) {
                let name = self.nodes.get(&id).cloned().unwrap_or_default();
                if let Err(e) = self.within_budget(id, &name) {
                    for &node in &added {
                        self.drop_node(node);
                    }
                    self.staged = true;
                    self.unstage();
                    return Err(e);
                }
            }
        }
        for entry in p.lock {
            if !self.performance.lock.iter().any(|old| {
                old.format == entry.format && old.id == entry.id && old.version == entry.version && old.platform == entry.platform
            }) {
                self.performance.lock.push(entry);
            }
        }
        let parts_before = self.parts.clone();
        let wires_before = self.wires.clone();
        let result = (|| -> Result<Vec<String>, String> {
            let mut flagged = Vec::new();
            for wire in &self.wires {
                if wire.owner != WireOwner::User || old_nodes.contains(&wire.from) == old_nodes.contains(&wire.to) {
                    continue;
                }
                let from = self.nodes.get(&wire.from).cloned().unwrap_or_else(|| "the input".to_owned());
                let to = self.nodes.get(&wire.to).cloned().unwrap_or_else(|| "the output".to_owned());
                flagged.push(format!("the wire from {from} to {to} was removed"));
            }
            self.wires.retain(|wire| !old_nodes.contains(&wire.from) && !old_nodes.contains(&wire.to));
            let users: Vec<Wire> = incoming_wires.iter().filter(|wire| wire.owner == WireOwner::User).cloned().collect();
            let mixes: Vec<Wire> = incoming_wires.iter().filter(|wire| wire.owner == WireOwner::Part).cloned().collect();
            for mut wire in users {
                wire.id = self.next_wire;
                self.next_wire += 1;
                self.wires.push(wire);
            }
            self.retire_chain(&old_nodes)?;
            if let Some(part) = self.parts.iter_mut().find(|part| part.id == part_id) {
                part.chain = sound_part.chain.clone();
                part.splits = sound_part.splits.clone();
                part.groups = sound_part.groups.clone();
            }
            self.build_parts()?;
            for wire in self.wires.iter_mut().filter(|wire| wire.owner == WireOwner::Part && wire.part == part_id) {
                for mix in &mixes {
                    if (mix.kind, mix.from, mix.to, mix.from_port, mix.to_port)
                        == (wire.kind, wire.from, wire.to, wire.from_port, wire.to_port)
                    {
                        (wire.level, wire.pan, wire.mute, wire.solo, wire.enabled) =
                            (mix.level, mix.pan, mix.mute, mix.solo, mix.enabled);
                        break;
                    }
                }
            }
            self.sync_wires()?;
            for mapping in &mappings {
                self.graph
                    .map_param_target(mapping.source, mapping.lane, mapping.target, mapping.param)
                    .map_err(|r| r.0.to_owned())?;
            }
            for &node in &old_nodes {
                self.forget_node(node);
                self.performance.loaded.remove(&node); // undo holds it: no Performance takes it over, nor is it kept warm
            }
            Ok(flagged)
        })();
        let flagged = match result {
            Ok(flagged) => flagged,
            Err(error) => {
                self.parts = parts_before;
                self.wires = wires_before;
                for &node in &old_nodes {
                    if self.performance.leaving.remove(&node) {
                        self.graph.set_retiring(node, self.disabled.contains(&node));
                    }
                }
                for &node in &added {
                    self.drop_node(node);
                    self.performance.loaded.remove(&node);
                }
                let _ = self.sync_wires();
                self.controls.next = control_merge.next_control;
                return Err(error);
            }
        };
        self.merge_sound_sections(part_id, &old_part, &old_nodes, sections, info, flagged, control_merge)
    }
    #[allow(clippy::too_many_arguments)]
    fn merge_sound_sections(
        &mut self,
        part_id: u32,
        _old_part: &Part,
        old_nodes: &BTreeSet<u32>,
        sections: load::Sections,
        info: super::PerformanceInfo,
        mut flagged: Vec<String>,
        control_merge: SoundControlMerge,
    ) -> Result<Vec<String>, String> {
        let SoundControlMerge {
            old_names,
            surviving,
            arriving,
            next_control,
            dropped_macro_targets,
        } = control_merge;
        self.controls.next = next_control;
        self.controls.list = surviving;
        for control in &mut self.controls.list {
            let targets = std::mem::take(&mut control.targets);
            for (target_index, target) in targets.into_iter().enumerate() {
                if let Some(flag) = dropped_macro_targets.get(&(control.id, target_index)) {
                    flagged.push(flag.clone());
                }
                if target.kind == TargetKind::Parameter && old_nodes.contains(&target.node) {
                    flagged.push(format!("{}: a target on the old plugins was removed", control.name));
                    continue;
                }
                if target.kind == TargetKind::Macro && target.macro_id == 0 {
                    continue;
                }
                control.targets.push(target);
            }
        }
        for scene in &mut self.scenes.list {
            scene.values.retain(|((node, _), _)| !old_nodes.contains(node));
            scene.off.retain(|node| !old_nodes.contains(node));
            scene.off_wires.retain(|wire| !old_nodes.contains(&wire.from) && !old_nodes.contains(&wire.to));
            scene.wires.retain(|mix| !old_nodes.contains(&mix.wire.from) && !old_nodes.contains(&mix.wire.to));
            for (id, _) in &mut scene.macros {
                if let Some(name) = old_names.get(id) {
                    *id = arriving.iter().find(|incoming| incoming.name == *name).map_or(0, |incoming| incoming.id);
                }
            }
            scene.macros.retain(|(id, _)| *id != 0);
        }
        self.scenes.untouched.retain(|(node, _)| !old_nodes.contains(node));
        self.physical.assignments.retain(|assignment| assignment.part != part_id);
        self.physical.assignments.extend(sections.assignments);
        self.controls.list.extend(arriving.iter().cloned());
        if let Some(part) = self.parts.iter_mut().find(|part| part.id == part_id) {
            part.name = info.name.clone();
            part.from = PartSource { sound: info.id.clone(), revision: info.revision.clone(), name: info.name.clone(), modified: false };
        }
        self.note_bases();
        self.settle_lanes(&arriving);
        Ok(flagged)
    }
    /// Load a Sound from a folder into a part without marking the library item used.
    pub fn load_sound_into(&mut self, part_id: u32, path: &Path) -> Result<Vec<String>, String> {
        self.load_sounds_into(&[(part_id, path)])
    }
    /// Sounds from folders into several parts: every one read before any part changes, then all of them in one commit, which
    /// is one undo step. One that fails leaves every part with what it plays.
    // shortcut: Sounds loaded together join an engine that plays here already, not one another's; merge each as it is read
    // when loading a set must fit in less memory.
    fn load_sounds_into(&mut self, sounds: &[(u32, &Path)]) -> Result<Vec<String>, String> {
        if self.staged {
            return Err(bad("commit staged graph edits before loading a Sound"));
        }
        self.record();
        for (i, &(part, _)) in sounds.iter().enumerate() {
            self.find_part(part)?;
            if sounds.iter().take(i).any(|s| s.0 == part) {
                return Err(bad("a part takes one Sound at a time"));
            }
        }
        let mut read = Vec::with_capacity(sounds.len());
        for &(part, path) in sounds {
            let prepared = self.read_sound(path, part)?;
            self.graph.reserve_ids(&prepared.next); // the next Sound's nodes are numbered after this one's
            read.push((part, prepared));
        }
        let (before, earlier) = (self.model(), self.performance.leaving.clone());
        let (mut flagged, mut notices, mut merged) = (Vec::new(), Vec::new(), 0);
        let mut result = Ok(());
        for (part, prepared) in read {
            match self.merge_sound(part, prepared) {
                Ok(lines) => flagged.extend(lines),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            notices.append(&mut self.performance.notices);
            merged += 1;
        }
        if result.is_ok() {
            self.performance.notices = notices;
            self.loading.extend(sounds.iter().map(|s| s.0));
            result = self.commit();
            for (part, _) in sounds {
                self.loading.remove(part);
            }
        }
        if let Err(e) = result {
            if merged > 0 {
                let now = self.model();
                self.apply(&now, &before).map_err(|undo| format!("{e}; and the parts loaded before it could not be put back: {undo}"))?;
            }
            return Err(e);
        }
        self.fit_ringing(&earlier)?;
        Ok(flagged)
    }

    /// `Session::loadSound`: load a library Sound into an existing part and mark it used.
    pub fn load_sound(&mut self, part_id: u32, id: &str) -> Result<Vec<String>, String> {
        self.load_sounds(&[(part_id, id)])
    }
    /// Library Sounds into several parts at once, all or none, as one undo step: a registration's, a style's backing parts.
    pub fn load_sounds(&mut self, sounds: &[(u32, &str)]) -> Result<Vec<String>, String> {
        let mut paths = Vec::with_capacity(sounds.len());
        {
            let library = self.library()?;
            for &(part, id) in sounds {
                let item = library.find(id).filter(|item| item.kind == "sound").ok_or_else(|| bad("no such Sound in the library"))?;
                paths.push((part, PathBuf::from(&item.path)));
            }
        }
        let folders: Vec<(u32, &Path)> = paths.iter().map(|(part, path)| (*part, path.as_path())).collect();
        let flagged = self.load_sounds_into(&folders)?;
        for (_, id) in sounds {
            self.library()?.used(id)?;
        }
        Ok(flagged)
    }
    /// `Session::savePartAsSound`: save a part as a new Sound, or as the next revision of its own.
    pub fn save_part_as_sound(&mut self, part_id: u32, name: &str, as_new: bool) -> Result<SoundSaved, String> {
        let part = self.find_part(part_id)?.clone();
        if name.len() > 256 || name.contains('\0') {
            return Err(bad("invalid Sound name"));
        }
        let existing = {
            let library = self.library()?;
            if as_new || part.from.sound.is_empty() {
                None
            } else {
                library.find(&part.from.sound).cloned().filter(|item| item.kind == "sound" && item.library.is_empty())
            }
        };
        let mut info = if let Some(item) = &existing {
            let types = self.library()?.types.clone();
            let mut info = sound_info(Path::new(&item.path), &types)?;
            info.revision = part.from.revision.clone();
            info
        } else {
            super::PerformanceInfo::default()
        };
        if !name.is_empty() {
            info.name = name.to_owned();
        }
        if info.name.is_empty() {
            info.name = part.name.clone();
        }
        let (written, left) = if let Some(item) = existing {
            let folder = PathBuf::from(item.path);
            let parent = folder.parent().ok_or_else(|| bad("invalid Sound folder"))?;
            let filename = folder.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            let fresh = parent.join(format!(".{filename}.new"));
            let old = parent.join(format!(".{filename}.old"));
            remove_all(&fresh)?;
            remove_all(&old)?;
            let (written, _, left) = self.write_document_inner(&fresh.to_string_lossy(), info, Some(&part))?;
            crate::files::versions::replace_folder(&fresh, &folder, &old)?;
            (written, left)
        } else {
            let folder = self.library()?.new_folder(&info.name, "sound")?;
            if let Some(parent) = folder.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let (written, _, left) = self.write_document_inner(&folder.to_string_lossy(), info, Some(&part))?;
            (written, left)
        };
        self.library()?.rescan();
        self.record();
        self.quiet += 1;
        if let Some(part) = self.parts.iter_mut().find(|part| part.id == part_id) {
            part.from = PartSource {
                sound: written.id.clone(),
                revision: written.revision.clone(),
                name: written.name.clone(),
                modified: false,
            };
        }
        self.quiet -= 1;
        self.baseline = Some(std::sync::Arc::new(self.model()));
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(SoundSaved { id: written.id, revision: written.revision, left })
    }
    /// `Session::partFromSound`: add a part playing a library Sound as one undo step.
    pub fn part_from_sound(&mut self, id: &str) -> Result<u32, String> {
        let name = {
            let library = self.library()?;
            library.find(id).filter(|item| item.kind == "sound").map(|item| item.name.clone()).ok_or_else(|| bad("no such Sound in the library"))?
        };
        self.begin_together(&format!("Add {name}"));
        let result = (|| {
            let part = self.add_part(&name, PartInput::default(), None)?;
            self.commit()?;
            match self.load_sound(part, id) {
                Ok(_) => Ok(part),
                Err(error) => {
                    self.remove_part(part)?;
                    self.commit()?;
                    Err(error)
                }
            }
        })();
        self.end_together();
        result
    }

    /// An empty Performance at its defaults, playing to this engine's outputs.
    fn blank_document(&self) -> Result<Value, String> {
        let outputs: Vec<String> = self.graph.output_ports().iter().map(|p| format!(r#"{{"id":{},"channels":{},"flags":0}}"#, p.id, p.channels)).collect();
        constant(&format!(
            r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"new","name":"","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null}},"libraries":[],"dependencies":{{"items":[]}},"transport":{{"tempo":120,"clockSource":"internal"}},"audioInputs":[],"audioOutputs":[{}],"nodes":[],"wires":[],"parts":[],"mappings":[],"pads":{},"key":{},"master":{{"level":1,"pan":0}},"scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"assignments":[],"lock":{{"plugins":[]}}}}"#,
            outputs.join(","),
            crate::rpc::pads_json(&Default::default()),
            super::musical_key_text(&Default::default())
        ))
    }

    /// `performance.new`: a new Performance in place of the open one, empty or with one part that plays the library Sound `id`
    /// and named after it. It opens as a saved one does: refused, it changes nothing. It is in no library until it is saved.
    pub fn new_performance(&mut self, sound: Option<&str>) -> Result<(), String> {
        let blank = self.blank_document()?;
        let Some(id) = sound else {
            // The estimate reads a folder, so the document is in one while it opens.
            let folder = oscairn_clap_host::state::temporary_folder(&std::env::temp_dir()).ok_or_else(|| bad("no temporary folder for a new one"))?;
            let written = std::fs::write(folder.join("performance.json"), r#"{"nodes":[],"wires":[],"parts":[]}"#).map_err(|e| e.to_string());
            let opened = written.and_then(|()| self.open_new(&folder, blank));
            let _ = std::fs::remove_dir_all(&folder);
            return opened;
        };
        let path = {
            let library = self.library()?;
            library.find(id).filter(|item| item.kind == "sound").map(|item| PathBuf::from(&item.path)).ok_or_else(|| bad("no such Sound in the library"))?
        };
        let target = Part {
            id: 1,
            name: String::new(),
            input: PartInput::default(),
            chain: Vec::new(),
            splits: Vec::new(),
            output: self.graph.output_ports().first().map(|p| p.id).ok_or("the graph has no audio outputs")?,
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            bus: 0,
            sends: Vec::new(),
            from: PartSource::default(),
            midi_out: Default::default(),
            key: None,
            groups: Vec::new(),
        };
        let (root, mut document) = self.sound_document(&path, &target)?;
        // What sound_performance takes from the open Performance is not this one's.
        for name in ["transport", "pads", "key", "master"] {
            document = replace_member(&document, name, load::field(&blank, name)?.clone());
        }
        self.open_new(&root, document)?;
        self.library()?.used(id)
    }

    /// RFC 0048 step 11, the Oscairn-shell standalone: a new Performance of one part, named after the plugin, playing the plugin
    /// at `path` (`plugin_id` in a file of several) from its init Sound where its package has one, with nothing to undo or save.
    pub fn new_standalone(&mut self, path: &str, plugin_id: &str) -> Result<u32, String> {
        self.new_performance(None)?;
        let node = self.add_block("", path, plugin_id)?.node;
        let name = self.graph.node(node).map(|n| n.host.descriptor(|d| d.name.to_string_lossy().into_owned())).unwrap_or_default();
        let part = self.add_part(&name, PartInput::default(), None)?;
        self.insert_into_part(part, 0, node, Default::default())?;
        self.commit()?;
        self.clear_history();
        self.performance.info.name = name;
        Ok(part)
    }

    fn open_new(&mut self, root: &Path, document: Value) -> Result<(), String> {
        self.performance.new = Some(document);
        // Fresh: a Sound's folder says nothing of when it was written, so no instance is known to hold its state still.
        let opened = self.load_performance(&root.to_string_lossy(), true);
        self.performance.new = None;
        opened?;
        self.performance.info = super::PerformanceInfo { name: std::mem::take(&mut self.performance.info.name), ..Default::default() };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::item_types::built_in;
    use crate::session::{MacroTarget, WireKind};

    const VALID_SOUND: &[u8] = br#"{"format":"oscairn.sound","version":9,"info":{"id":"s","name":"S","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null},"dependencies":{"items":[]},"nodes":[]}"#;

    #[test]
    fn sound_info_is_strict() {
        assert!(sound_info_from_bytes(VALID_SOUND, &built_in()).is_ok());
        let text = String::from_utf8_lossy(VALID_SOUND);
        for document in [
            text.replace("\"name\":\"S\"", "\"name\":7"),
            text.replace("\"id\":\"s\"", "\"id\":\"\""),
            text.replace("\"tags\":[]", "\"tags\":{}"),
            text.replace("\"version\":9", "\"version\":8"),
        ] {
            assert!(sound_info_from_bytes(document.as_bytes(), &built_in()).is_err(), "{document}");
        }
    }

    #[test]
    fn combined_control_paths_are_checked() -> Result<(), String> {
        let old: Vec<Macro> = (1..=4096)
            .map(|id| Macro { id, part: 1, name: format!("C{id}"), ..Macro::default() })
            .collect();
        let incoming: Vec<Macro> = old
            .iter()
            .map(|control| Macro { id: control.id, name: control.name.clone(), ..Macro::default() })
            .collect();
        let mut controls = old;
        controls.push(Macro {
            id: 5000,
            part: 0,
            name: "External".into(),
            targets: (1..=4096)
                .map(|id| MacroTarget { kind: TargetKind::Macro, macro_id: id, ..MacroTarget::default() })
                .collect(),
            ..Macro::default()
        });
        let error = match prepare_sound_controls(&controls, 6000, 1, &incoming) {
            Err(error) => error,
            Ok(_) => return Err("the combined control graph was accepted".into()),
        };
        assert!(error.contains("more than 4096 paths"), "{error}");
        Ok(())
    }

    // A Sound refused once the old chain already retires: the part has it back, the note held on it too, and nothing rings out.
    #[test]
    fn a_change_that_fails_late_puts_the_chain_back() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let mut render = |session: &mut Session, blocks: u32| -> Result<f32, String> {
            let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
            for _ in 0..blocks {
                session.service()?;
                audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
            }
            Ok(left.iter().fold(0.0, |most, v| v.abs().max(most)))
        };
        let node = session.add("synth", &synth, "")?;
        let part = session.add_part("Keys", crate::session::PartInput::default(), None)?;
        session.insert_into_part(part, 0, node, Default::default())?;
        session.commit()?;
        let root = std::env::temp_dir().join(format!("oscairn-sounds-late-{}", std::process::id()));
        remove_all(&root)?;
        let own = session.find_part(part)?.clone();
        session.write_document_inner(&root.to_string_lossy(), super::super::PerformanceInfo::default(), Some(&own))?;
        session.note(true, 60, 1.0, 0)?;
        render(&mut session, 8)?;
        let (routes, history) = (session.graph.audio_routes().len(), session.history());

        let mut prepared = session.read_sound(&root, part)?;
        remove_all(&root)?;
        let from = prepared.next.nodes().next().ok_or("no node")?.0;
        let to_output = session.wires.iter().find(|w| w.kind == WireKind::Audio).cloned().ok_or("no wire to the output")?;
        let refused = Wire { from, owner: WireOwner::User, level: f64::INFINITY, live: false, faders: Vec::new(), ..to_output }; // by the graph
        prepared.wires.push(refused);
        assert!(session.merge_sound(part, prepared).is_err());
        session.commit()?;
        assert!(session.performance.leaving.is_empty() && session.graph.draining().is_empty(), "nothing rings out");
        assert_eq!(session.nodes.keys().collect::<Vec<_>>(), [&node], "the part's own chain");
        assert_eq!((session.graph.audio_routes().len(), session.history()), (routes, history));
        assert!(render(&mut session, 8)? > 1e-3, "its note is still held");
        session.note(false, 60, 0.0, 0)?;
        render(&mut session, 48000 * 5 / 256)?;
        assert!(render(&mut session, 1)? < 1e-4, "until its key is let go");
        Ok(())
    }

    #[test]
    fn remove_all_handles_files_and_directories() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("oscairn-sounds-remove-{}", std::process::id()));
        let _ = remove_all(&root);
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let stale = root.join("stale");
        std::fs::write(&stale, b"stale").map_err(|e| e.to_string())?;
        remove_all(&stale)?;
        assert!(!stale.exists());
        let directory = root.join("directory");
        std::fs::create_dir(&directory).map_err(|e| e.to_string())?;
        std::fs::write(directory.join("child"), b"child").map_err(|e| e.to_string())?;
        remove_all(&directory)?;
        assert!(!directory.exists());
        remove_all(&root)?;
        Ok(())
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sound documents read through the Performance reader's node and section code.
//! `performance.cpp`'s loadSoundInto reads one part; the adapter gives that reader the
//! equivalent one-part document, without changing the Sound's files or weakening its checks.

use super::load::{self, Prepared};
use super::{bad, numeric, SoundSaved};
use crate::json::{self, Value};
use crate::session::{ChangeKind, InputKind, Part, PartInput, PartSource, Session, TargetKind, Wire, WireOwner};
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

fn sound_info(root: &Path) -> Result<super::PerformanceInfo, String> {
    let file = root.join("sound.json");
    let bytes = oscairn_clap_host::state::read(&file, 4 * 1024 * 1024).map_err(|f| f.message)?;
    if let Some(error) = json::preflight(&bytes, 32) {
        return Err(bad(error));
    }
    let doc = json::parse(&bytes).ok_or_else(|| bad("invalid JSON"))?;
    load::read_info(&doc)
}

fn remove_all(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn next_free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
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

impl Session {
    /// A Sound as the one-part Performance document the existing reader understands.
    /// Node keys, state folders and all Sound-owned sections stay as they were on disk.
    fn sound_performance(&self, d: &Value, target: &Part) -> Result<Value, String> {
        load::fields(
            d,
            &["format", "version", "info", "libraries", "nodes", "wires", "part", "mappings", "controls", "assignments", "lock"],
        )?;
        if load::text(Some(load::field(d, "format")?))? != "oscairn.sound" || load::integer(load::field(d, "version")?, u32::MAX)? != 8 {
            return Err(bad("not a version 8 Sound"));
        }
        load::fields(
            load::field(d, "info")?,
            &["id", "name", "description", "tags", "color", "revision", "parent", "hash", "origin"],
        )?;
        let info = load::read_info(d)?;
        let sound_part = load::field(d, "part")?;
        load::fields(sound_part, &["chain", "splits"])?;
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
            load::fields(control, &["id", "part", "name", "value", "targets", "source"])?;
            controls.push(replace_member(control, "part", number(part_id)));
        }
        let mut assignments = Vec::new();
        for assignment in load::array(load::field(d, "assignments")?, 4096)? {
            load::fields(assignment, &["control", "kind", "node", "param", "id", "part", "passes"])?;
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
        let part = object(vec![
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
            ("from", Value::Null),
        ]);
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
        let outputs = self
            .graph
            .output_ports()
            .iter()
            .map(|p| object(vec![("id", number(p.id)), ("channels", number(p.channels)), ("flags", number(0))]))
            .collect();
        let pads = json::parse(crate::rpc::pads_json(&self.pads).as_bytes()).ok_or_else(|| "internal pad map is invalid".to_owned())?;
        Ok(object(vec![
            ("format", string("oscairn.performance")),
            ("version", number(13)),
            ("info", load::field(d, "info")?.clone()),
            ("libraries", load::field(d, "libraries")?.clone()),
            ("transport", transport),
            ("audioInputs", constant("[]")?),
            ("audioOutputs", Value::Array(outputs)),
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

    /// Read a Sound's nodes and its one part beside the playing graph, without taking over instances.
    pub(super) fn read_sound(&mut self, root: &Path, part_id: u32) -> Result<Prepared, String> {
        super::validate_tree(root)?;
        let file = root.join("sound.json");
        let bytes = oscairn_clap_host::state::read(&file, 4 * 1024 * 1024).map_err(|f| f.message)?;
        if let Some(error) = json::preflight(&bytes, 32) {
            return Err(bad(error));
        }
        let doc = json::parse(&bytes).ok_or_else(|| bad("invalid JSON"))?;
        let target = self.find_part(part_id)?.clone();
        let performance = self.sound_performance(&doc, &target)?;
        self.read_value(root, &mut [], false, performance)
    }
    fn merge_sound(&mut self, part_id: u32, mut p: Prepared) -> Result<Vec<String>, String> {
        let old_part = self.find_part(part_id)?.clone();
        let old_nodes = super::super::controls::part_nodes(&old_part);
        let sound_part = p.parts.first().cloned().ok_or_else(|| bad("a Sound has no part"))?;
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
            if let Some(mode) = p.off_modes.get(&id) {
                self.off_modes.insert(id, *mode);
            }
            if p.disabled.contains(&id) {
                self.disabled.insert(id);
            }
            if let Some(origin) = p.origins.get(&id) {
                self.performance.loaded.insert(id, origin.clone());
            }
            if let Some(node) = self.graph.node(id) {
                let values: Vec<_> = node
                    .host
                    .parameters(|ps| ps.iter().map(|q| ((id, q.id), node.host.parameter_value(q.id))).collect());
                self.observed.extend(values);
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
            if let Some(part) = self.parts.iter_mut().find(|part| part.id == part_id) {
                part.chain = sound_part.chain.clone();
                part.splits = sound_part.splits.clone();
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
                self.drop_node(node);
                self.performance.loaded.remove(&node);
            }
            Ok(flagged)
        })();
        let flagged = match result {
            Ok(flagged) => flagged,
            Err(error) => {
                self.parts = parts_before;
                self.wires = wires_before;
                for &node in &added {
                    self.drop_node(node);
                    self.performance.loaded.remove(&node);
                }
                let _ = self.sync_wires();
                return Err(error);
            }
        };
        self.merge_sound_sections(part_id, &old_part, &old_nodes, sections, info, flagged)
    }
    #[allow(clippy::too_many_arguments)]
    fn merge_sound_sections(
        &mut self,
        part_id: u32,
        _old_part: &Part,
        old_nodes: &BTreeSet<u32>,
        mut sections: load::Sections,
        info: super::PerformanceInfo,
        mut flagged: Vec<String>,
    ) -> Result<Vec<String>, String> {
        let old_controls: BTreeSet<u32> = self.controls.list.iter().filter(|m| m.part == part_id).map(|m| m.id).collect();
        let old_names: BTreeMap<u32, String> = self
            .controls
            .list
            .iter()
            .filter(|m| old_controls.contains(&m.id))
            .map(|m| (m.id, m.name.clone()))
            .collect();
        let mut control_ids = BTreeMap::new();
        for control in &sections.macros {
            let id = self.controls.next;
            self.controls.next += 1;
            control_ids.insert(control.id, id);
        }
        let mut arriving = std::mem::take(&mut sections.macros);
        for control in &mut arriving {
            control.part = part_id;
            control.id = control_ids.get(&control.id).copied().ok_or_else(|| bad("unknown control ID"))?;
            for target in &mut control.targets {
                if target.kind == TargetKind::Macro {
                    target.macro_id = control_ids.get(&target.macro_id).copied().ok_or_else(|| bad("control target of an unknown control"))?;
                }
            }
        }
        let mut next = Vec::new();
        for original in &self.controls.list {
            if old_controls.contains(&original.id) {
                continue;
            }
            let mut control = original.clone();
            for target in &mut control.targets {
                if target.kind != TargetKind::Macro || !old_controls.contains(&target.macro_id) {
                    continue;
                }
                let name = old_names.get(&target.macro_id).cloned().unwrap_or_default();
                if let Some(same) = arriving.iter().find(|incoming| incoming.name == name) {
                    target.macro_id = same.id;
                } else {
                    flagged.push(format!("{}: its target {name} is not in the Sound and was removed", control.name));
                    target.macro_id = 0;
                }
            }
            next.push(control);
        }
        let mut all = next.clone();
        all.extend(arriving.iter().cloned());
        if super::super::controls::control_paths(&all) > super::super::controls::CONTROL_VISITS {
            return Err(bad("a control reaches other controls by more than 4096 paths"));
        }
        self.controls.list = next;
        for control in &mut self.controls.list {
            let targets = std::mem::take(&mut control.targets);
            for target in targets {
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
        self.loading.insert(part_id);
        let committed = self.commit();
        self.loading.remove(&part_id);
        committed?;
        Ok(flagged)
    }
    /// Load a Sound from a folder into a part without marking the library item used.
    pub fn load_sound_into(&mut self, part_id: u32, path: &Path) -> Result<Vec<String>, String> {
        let prepared = self.read_sound(path, part_id)?;
        self.merge_sound(part_id, prepared)
    }

    /// `Session::loadSound`: load a library Sound into an existing part and mark it used.
    pub fn load_sound(&mut self, part_id: u32, id: &str) -> Result<Vec<String>, String> {
        let path = {
            let library = self.library()?;
            let item = library.find(id).filter(|item| item.kind == "sound").cloned().ok_or_else(|| bad("no such Sound in the library"))?;
            item.path
        };
        let flagged = self.load_sound_into(part_id, Path::new(&path))?;
        self.library()?.used(id)?;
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
            let mut info = sound_info(Path::new(&item.path))?;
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
            std::fs::rename(&folder, &old).map_err(|e| e.to_string())?;
            std::fs::rename(&fresh, &folder).map_err(|e| e.to_string())?;
            remove_all(&old)?;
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
}

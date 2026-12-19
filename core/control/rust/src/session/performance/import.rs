// SPDX-License-Identifier: AGPL-3.0-or-later
//! Inspecting and importing parts and scenes from another Performance
//! (`performanceContents` and `importPerformance` in `core/control/src/performance.cpp`).
//!
//! shortcut: importing a part with splits, a bus, sends, MIDI out or `from` (`PartSource`) is
//! refused via `unheld(...)`, though `load.rs` now reads splits, buses and sends; port them here
//! from `importPerformance` before the flip. Transitive bus/send closure is still computed
//! on the JSON before that check so error ordering stays close to C++.

use super::load::{
    array, boolean, check_host_ports, check_note_ports, empty, field, fields, has_param, input_from, integer, key_from, master_from, number, parameter_refs,
    read_document, read_lock, scene_moves, scene_scope, scene_tempo, stand_in, state_refusal, text, unheld, wire_ref, zones_from, Loaded,
    MAX_AUDIO_CHANNELS, MAX_AUDIO_CONNECTIONS,
};
use super::super::controls::control_paths;
use super::super::{
    InputKind, LaneState, Macro, MacroTarget, OffMode, Part, PartState, Scene, Session, TargetKind, Wire, WireKind, WireMix, WireOwner, WireRef, GRAPH_INPUT,
    GRAPH_OUTPUT,
};
use super::{bad, lv2_path, validate_tree, LockEntry};
use crate::json::{self, Value};
use crate::rpc;
use oscairn_clap_host::state;
use oscairn_engine_core::graph::Mapping;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

const CONTROL_VISITS: usize = 4096;

/// One part listed by `performance.contents`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartEntry {
    pub id: u32,
    pub name: String,
    pub bus: bool,
}

/// One scene listed by `performance.contents`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneEntry {
    pub id: u32,
    pub name: String,
}

/// Result of `performance.contents` (`Control::PerformanceContents`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PerformanceContents {
    pub parts: Vec<PartEntry>,
    pub scenes: Vec<SceneEntry>,
}

/// Result of `performance.import` (`Control::Imported`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub parts: Vec<u32>,
    pub notes: Vec<String>,
}

fn next_free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{name} {n}");
        if !taken(&candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

fn merge_lock(existing: &mut Vec<LockEntry>, incoming: Vec<LockEntry>) {
    for e in incoming {
        if !existing.iter().any(|x| x.format == e.format && x.id == e.id && x.version == e.version && x.platform == e.platform) {
            existing.push(e);
        }
    }
}

fn collect_keys(list: &Value, keys: &mut BTreeSet<String>) -> Result<(), String> {
    for n in array(list, 256)? {
        if let Value::String(_) = n {
            keys.insert(text(Some(n))?.to_owned());
        }
    }
    Ok(())
}

impl Session {
    /// `Session::performanceContents`: lists the parts and scenes of a saved Performance folder.
    pub fn performance_contents(&self, directory: &str) -> Result<PerformanceContents, String> {
        if directory.is_empty() || directory.contains('\0') {
            return Err(bad("invalid directory"));
        }
        let at = Path::new(directory);
        let root = std::fs::canonicalize(at).map_err(|e| state::std_fs_error("canonical", &e, &[at, Path::new("")]).message)?;
        let doc = read_document(&root)?;
        if text(doc.member("format"))? != "oscairn.performance" || integer(field(&doc, "version")?, u32::MAX)? != 13 {
            return Err(bad("unsupported format version"));
        }
        let mut out = PerformanceContents::default();
        for p in array(field(&doc, "parts")?, 256)? {
            let id = integer(field(p, "id")?, u32::MAX)?;
            let name = text(Some(field(p, "name")?))?.to_owned();
            let bus = text(Some(field(field(p, "input")?, "kind")?))? == "bus";
            out.parts.push(PartEntry { id, name, bus });
        }
        for s in array(field(&doc, "scenes")?, 256)? {
            let id = integer(field(s, "id")?, u32::MAX)?;
            let name = text(Some(field(s, "name")?))?.to_owned();
            out.scenes.push(SceneEntry { id, name });
        }
        Ok(out)
    }

    /// `Session::importPerformance`: imports another Performance (or chosen parts and scenes)
    /// into the currently open Performance as a single undo step.
    pub fn import_performance(&mut self, directory: &str, chosen: &[u32], chosen_scenes: &[u32]) -> Result<Imported, String> {
        if self.staged {
            return Err(bad("commit staged graph edits before importing"));
        }
        self.record();
        if directory.is_empty() || directory.contains('\0') {
            return Err(bad("invalid directory"));
        }
        let at = Path::new(directory);
        let root = std::fs::canonicalize(at).map_err(|e| state::std_fs_error("canonical", &e, &[at, Path::new("")]).message)?;
        validate_tree(&root)?;
        let doc = read_document(&root)?;
        let d = &doc;
        fields(
            d,
            &[
                "format",
                "version",
                "info",
                "libraries",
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
        merge_lock(&mut self.performance.lock, read_lock(d)?);
        if text(d.member("format"))? != "oscairn.performance" || integer(field(d, "version")?, u32::MAX)? != 13 {
            return Err(bad("unsupported format version"));
        }
        fields(field(d, "info")?, &["id", "name", "description", "tags", "color", "revision", "parent", "hash", "origin"])?;

        let part_list = array(field(d, "parts")?, 256)?;
        let mut by_id: BTreeMap<u32, &Value> = BTreeMap::new();
        for p in part_list {
            let id = integer(field(p, "id")?, u32::MAX)?;
            if id == 0 || by_id.insert(id, p).is_some() {
                return Err(bad("invalid or duplicate part"));
            }
        }
        let scene_list = array(field(d, "scenes")?, 256)?;
        let whole = chosen.is_empty() && chosen_scenes.is_empty();
        if !whole && chosen.is_empty() {
            return Err(bad("choose at least one part to import"));
        }
        if !whole && chosen_scenes.is_empty() && !scene_list.is_empty() {
            return Err(bad("choose at least one scene to import"));
        }

        let mut taking: BTreeSet<u32> = BTreeSet::new();
        if whole {
            taking.extend(by_id.keys().copied());
        } else {
            let mut stack: Vec<u32> = chosen.to_vec();
            while let Some(id) = stack.pop() {
                let Some(&p) = by_id.get(&id) else {
                    return Err(bad(format!("no part {id} in that Performance")));
                };
                if !taking.insert(id) {
                    continue;
                }
                let bus = integer(field(p, "bus")?, u32::MAX)?;
                if bus != 0 {
                    stack.push(bus);
                }
                for s in array(field(p, "sends")?, 256)? {
                    let sb = integer(field(s, "bus")?, u32::MAX)?;
                    if sb != 0 {
                        stack.push(sb);
                    }
                }
            }
        }

        let mut keys: BTreeSet<String> = BTreeSet::new();
        if !whole {
            for &id in &taking {
                if let Some(&p) = by_id.get(&id) {
                    collect_keys(field(p, "chain")?, &mut keys)?;
                    for sp in array(field(p, "splits")?, 256)? {
                        for k in ["splitter", "joiner"] {
                            if let Value::String(_) = field(sp, k)? {
                                keys.insert(text(sp.member(k))?.to_owned());
                            }
                        }
                        for l in array(field(sp, "lanes")?, 16)? {
                            collect_keys(field(l, "chain")?, &mut keys)?;
                        }
                    }
                }
            }
        }

        let mut added: Vec<u32> = Vec::new();
        let mut ids = self.add_imported_nodes(d, &root, &mut added, (!whole).then_some(&keys))?;
        ids.insert("input".to_owned(), GRAPH_INPUT);
        ids.insert("output".to_owned(), GRAPH_OUTPUT);

        let parsed = self.parse_imported_body(d, part_list, scene_list, &taking, whole, chosen_scenes, &ids);
        let (parts, users, mixes, mappings, macros, untouched, mut scenes, mut notes) = match parsed {
            Ok(v) => v,
            Err(e) => {
                for &n in &added {
                    self.drop_node(n);
                }
                let _ = self.graph.commit(false);
                self.staged = false;
                return Err(e);
            }
        };

        let parts_before = self.parts.clone();
        let wires_before = self.wires.clone();
        let next_wire_before = self.next_wire;
        let applied = (|| -> Result<(), String> {
            self.parts.extend(parts.iter().cloned());
            for mut w in users {
                w.id = self.next_wire;
                self.next_wire = self.next_wire.saturating_add(1);
                self.wires.push(w);
            }
            self.build_parts()?;
            for w in &mut self.wires {
                if w.owner == WireOwner::Part && parts.iter().any(|p| p.id == w.part) {
                    if let Some(m) = mixes
                        .iter()
                        .find(|m| m.kind == w.kind && m.from == w.from && m.to == w.to && m.from_port == w.from_port && m.to_port == w.to_port)
                    {
                        (w.level, w.pan, w.mute, w.solo, w.enabled) = (m.level, m.pan, m.mute, m.solo, m.enabled);
                    }
                }
            }
            self.sync_wires()
        })();
        if let Err(e) = applied {
            self.parts = parts_before;
            self.wires = wires_before;
            self.next_wire = next_wire_before;
            let _ = self.sync_wires();
            for &n in &added {
                self.wires.retain(|w| w.from != n && w.to != n);
                self.drop_node(n);
            }
            let _ = self.graph.commit(false);
            self.staged = false;
            return Err(e);
        }

        let mut result_parts = Vec::with_capacity(parts.len());
        for p in &parts {
            self.next_part = self.next_part.max(p.id.saturating_add(1));
            result_parts.push(p.id);
        }
        for m in mappings {
            let _ = self.graph.map_param_target(m.source, m.lane, m.target, m.param);
        }
        for m in &macros {
            self.controls.next = self.controls.next.max(m.id.saturating_add(1));
        }
        let arriving_macros = macros.clone();
        self.controls.list.extend(macros);
        self.note_bases();
        self.settle_lanes(&arriving_macros);
        self.scenes.untouched.extend(untouched);

        // Existing scenes keep what arrives as it arrives; arriving scenes keep what was here as it is now.
        {
            let mut now = Scene::default();
            self.capture(&mut now);
            let arriving: BTreeSet<u32> = added.iter().copied().collect();
            let new_parts: BTreeSet<u32> = parts.iter().map(|p| p.id).collect();
            let new_controls: BTreeSet<u32> = arriving_macros.iter().map(|m| m.id).collect();
            let comes = |r: &WireRef| arriving.contains(&r.from) || arriving.contains(&r.to) || new_parts.contains(&r.part);
            let fill = |scene: &mut Scene, take_arriving: bool| {
                for &n in &now.off {
                    if arriving.contains(&n) == take_arriving {
                        scene.off.push(n);
                    }
                }
                for r in &now.off_wires {
                    if comes(r) == take_arriving {
                        scene.off_wires.push(*r);
                    }
                }
                for st in &now.parts {
                    if new_parts.contains(&st.part) == take_arriving && !scene.parts.iter().any(|x| x.part == st.part) {
                        scene.parts.push(st.clone());
                    }
                }
                for m in &now.wires {
                    if comes(&m.wire) == take_arriving && !scene.wires.iter().any(|x| x.wire == m.wire) {
                        scene.wires.push(m.clone());
                    }
                }
                for &v in &now.values {
                    if arriving.contains(&v.0 .0) == take_arriving && !scene.values.iter().any(|x| x.0 == v.0) {
                        scene.values.push(v);
                    }
                }
                for &v in &now.macros {
                    if new_controls.contains(&v.0) == take_arriving && !scene.macros.iter().any(|x| x.0 == v.0) {
                        scene.macros.push(v);
                    }
                }
            };
            for scene in &mut self.scenes.list {
                fill(scene, true);
            }
            for scene in &mut scenes {
                fill(scene, false);
                scene.master_level = now.master_level;
                scene.master_pan = now.master_pan;
            }
        }
        for s in &scenes {
            self.scenes.next = self.scenes.next.max(s.id.saturating_add(1));
        }
        self.scenes.list.extend(scenes);
        self.staged = true;
        self.commit()?;
        notes.shrink_to_fit();
        Ok(Imported { parts: result_parts, notes })
    }

    fn add_imported_nodes(
        &mut self,
        d: &Value,
        root: &Path,
        added: &mut Vec<u32>,
        only: Option<&BTreeSet<String>>,
    ) -> Result<BTreeMap<String, u32>, String> {
        let refs = parameter_refs(d)?;
        let no_refs = BTreeSet::new();
        let stamped = format!("@{}", super::load::stamp(root).unwrap_or(0));
        let mut ids = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let nodes = array(field(d, "nodes")?, 256)?;
        // RFC 0045's plugin groups: each plugin placed with those its audio would be rendered with, so a policy grouping
        // them (compute.workers) puts them in one process.
        let placed = super::load::document_placement(nodes, array(field(d, "wires")?, super::load::MAX_AUDIO_CONNECTIONS)?)?;
        let result = (|| -> Result<(), String> {
            for node in nodes {
                fields(
                    node,
                    &["key", "name", "plugin", "engine", "inputs", "outputs", "noteInputs", "noteOutputs", "assets", "enabled", "offMode", "role", "sound"],
                )?;
                let key = text(node.member("key"))?;
                let _placement = oscairn_engine_core::PlacementScope::new(placed.get(key).cloned().unwrap_or_default());
                let digits = key.get(5..).is_some_and(|k| k.bytes().all(|c| c.is_ascii_digit()));
                if key.len() < 6 || key.len() > 12 || !key.starts_with("node-") || !digits || !seen.insert(key.to_owned()) {
                    return Err(bad("invalid or duplicate node key"));
                }
                if let Some(filter) = only {
                    if !filter.contains(key) {
                        continue;
                    }
                }
                if text(node.member("engine"))? != key || !matches!(field(node, "sound")?, Value::Null) {
                    return Err(unheld("a shared engine"));
                }
                if !empty(node.member("assets")) {
                    return Err(unheld("sound assets"));
                }
                let plugin = field(node, "plugin")?;
                fields(plugin, &["format", "id", "version", "pathHint"])?;
                let (format, id, version, path) = (
                    text(plugin.member("format"))?,
                    text(plugin.member("id"))?,
                    text(plugin.member("version"))?,
                    text(plugin.member("pathHint"))?,
                );
                if (format != "clap" && format != "lv2") || id.is_empty() || path.is_empty() || lv2_path(path) != (format == "lv2") {
                    return Err(bad("invalid plugin identity or format"));
                }
                if format == "lv2" {
                    return Err(unheld("an LV2 plugin"));
                }
                let raw_name = text(node.member("name"))?;
                let name = if raw_name.is_empty() {
                    String::new()
                } else {
                    next_free(raw_name, |cand| self.nodes.values().any(|n| n == cand))
                };
                let snapshot = root.join("nodes").join(key);
                let node_refs = refs.get(key).unwrap_or(&no_refs);
                let mut reason = "not installed".to_owned();
                let saved_candidate = self.saved_build(path);
                let stored_candidate = Session::stored_plugin(format, id, version);
                if saved_candidate.is_none() && Path::new(path).exists() {
                    reason = "its saved path is not an installed plugin build, and plugins load only from installed builds".to_owned();
                }
                let mut runtime: Option<u32> = None;
                let mut loaded_origin: Option<Loaded> = None;
                for candidate in [saved_candidate, stored_candidate].into_iter().flatten() {
                    let at = candidate.to_string_lossy().into_owned();
                    match self.graph.add(&at, id) {
                        Ok(n) => {
                            let have = self
                                .graph
                                .node(n)
                                .map(|x| x.host.descriptor(|desc| desc.version.to_string_lossy().into_owned()))
                                .unwrap_or_default();
                            if have == version {
                                let build = self.build_digest(&at, false);
                                let restored = (|| -> Result<(), String> {
                                    let h = self.graph.node(n).map(|x| x.host.clone()).ok_or("no such node")?;
                                    super::pool::load(&h, &snapshot.to_string_lossy()).map_err(|f| f.message)?;
                                    check_host_ports(node, &h)?;
                                    if !check_note_ports(node, &h)? {
                                        return Err(bad("note port layout changed"));
                                    }
                                    Ok(())
                                })();
                                match restored {
                                    Ok(()) => {
                                        loaded_origin = Some(Loaded { build, source: format!("{}{stamped}", snapshot.display()) });
                                        runtime = Some(n);
                                    }
                                    Err(e) if state_refusal(&e) => {
                                        self.graph.remove(n);
                                        let host = Arc::new(stand_in(node, &snapshot, node_refs, &e, true)?);
                                        runtime = Some(self.graph.add_host(host)?);
                                    }
                                    Err(e) => {
                                        self.graph.remove(n);
                                        return Err(bad(format!("cannot restore {raw_name} ({id}): {e}")));
                                    }
                                }
                                break;
                            }
                            self.graph.remove(n);
                            reason = format!("version {have} installed");
                        }
                        Err(e) => reason = e,
                    }
                }
                let n = match runtime {
                    Some(n) => n,
                    None => {
                        let host = Arc::new(stand_in(node, &snapshot, node_refs, &reason, false)?);
                        self.graph.add_host(host)?
                    }
                };
                added.push(n);
                self.nodes.insert(n, name);
                if let Some(origin) = loaded_origin {
                    self.performance.loaded.insert(n, origin);
                }
                if !boolean(field(node, "enabled")?)? {
                    self.disabled.insert(n);
                }
                if let Some(m) = node.member("offMode") {
                    self.off_modes.insert(n, OffMode::named(text(Some(m))?).ok_or_else(|| bad("invalid off mode"))?);
                }
                if let Some(r) = node.member("role") {
                    let role = text(Some(r))?;
                    if !Session::NODE_ROLES.contains(&role) {
                        return Err(bad("invalid node role"));
                    }
                    self.roles.insert(n, role.to_owned());
                }
                if let Some(hosted) = self.graph.node(n) {
                    let values: Vec<_> = hosted.host.parameters(|ps| ps.iter().map(|p| ((n, p.id), hosted.host.parameter_value(p.id))).collect());
                    self.observed.extend(values);
                }
                ids.insert(key.to_owned(), n);
            }
            Ok(())
        })();
        if let Err(e) = result {
            for &n in added.iter() {
                self.drop_node(n);
            }
            let _ = self.graph.commit(false);
            self.staged = false;
            return Err(e);
        }
        Ok(ids)
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn parse_imported_body(
        &self,
        d: &Value,
        part_list: &[Value],
        scene_list: &[Value],
        taking: &BTreeSet<u32>,
        whole: bool,
        chosen_scenes: &[u32],
        ids: &BTreeMap<String, u32>,
    ) -> Result<(Vec<Part>, Vec<Wire>, Vec<Wire>, Vec<Mapping>, Vec<Macro>, Vec<(u32, u32)>, Vec<Scene>, Vec<String>), String> {
        let has = |v: &Value| -> Result<bool, String> { Ok(ids.contains_key(text(Some(v))?)) };
        let node_of = |v: &Value| -> Result<u32, String> {
            let key = text(Some(v))?;
            ids.get(key).copied().ok_or_else(|| bad(format!("unknown node reference {key}")))
        };
        let check_param = |n: u32, param: u32| -> Result<(), String> {
            if !has_param(&self.graph, n, param) {
                return Err(bad(format!("unknown parameter {param}")));
            }
            Ok(())
        };
        let outputs: Vec<u32> = self.graph.output_ports().iter().map(|p| p.id).collect();
        let mut notes = Vec::new();
        let mut part_ids: BTreeMap<u32, u32> = BTreeMap::new();
        let mut next_id = self.next_part;
        for p in part_list {
            let file_id = integer(field(p, "id")?, u32::MAX)?;
            if taking.contains(&file_id) {
                part_ids.insert(file_id, next_id);
                next_id = next_id.saturating_add(1);
            }
        }
        let mut scene_ids: BTreeMap<u32, u32> = BTreeMap::new();
        {
            let mut in_file = BTreeSet::new();
            for s in scene_list {
                in_file.insert(integer(field(s, "id")?, u32::MAX)?);
            }
            for &id in chosen_scenes {
                if !in_file.contains(&id) {
                    return Err(bad(format!("no scene {id} in that Performance")));
                }
            }
            let mut next_scene = self.scenes.next;
            for s in scene_list {
                let id = integer(field(s, "id")?, u32::MAX)?;
                if whole || chosen_scenes.contains(&id) {
                    scene_ids.insert(id, next_scene);
                    next_scene = next_scene.saturating_add(1);
                }
            }
        }

        let empty_midi_out = json::parse(br#"{"devices":[],"channel":0}"#);
        let mut parts = Vec::new();
        for p in part_list {
            let file_id = integer(field(p, "id")?, u32::MAX)?;
            if !taking.contains(&file_id) {
                continue;
            }
            fields(p, &["id", "name", "input", "chain", "splits", "output", "bus", "sends", "level", "pan", "mute", "solo", "midiOut", "key", "from"])?;
            for (section, what) in [("splits", "a split"), ("bus", "a bus"), ("sends", "a send"), ("from", "a part's Sound")] {
                if !empty(p.member(section)) {
                    return Err(unheld(what));
                }
            }
            if empty_midi_out.as_ref() != p.member("midiOut") {
                return Err(unheld("a part's MIDI out"));
            }
            let name = text(Some(field(p, "name")?))?.to_owned();
            let input = input_from(field(p, "input")?)?;
            if input.kind == InputKind::Audio {
                return Err(bad(format!("{name} listens to an audio input this device does not have")));
            }
            let mut output = integer(field(p, "output")?, u32::MAX)?;
            if !outputs.contains(&output) {
                if let Some(&first_out) = outputs.first() {
                    notes.push(format!("{name} plays to the first output: this device has no output {output}"));
                    output = first_out;
                }
            }
            let mut chain = Vec::new();
            for n in array(field(p, "chain")?, 256)? {
                if matches!(n, Value::Object(_)) {
                    return Err(unheld("a split"));
                }
                chain.push(node_of(n)?);
            }
            let level = number(field(p, "level")?)?;
            let pan = number(field(p, "pan")?)?;
            if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                return Err(bad("invalid part level or pan"));
            }
            let key = match field(p, "key")? {
                Value::Null => None,
                k => Some(key_from(k)?),
            };
            let mapped_id = *part_ids.get(&file_id).ok_or_else(|| bad("a reference to something not in that Performance"))?;
            parts.push(Part {
                id: mapped_id,
                name,
                input,
                chain,
                splits: Vec::new(),
                output,
                bus: 0,
                level,
                pan,
                mute: boolean(field(p, "mute")?)?,
                solo: boolean(field(p, "solo")?)?,
                sends: Vec::new(),
                from: Default::default(),
                key,
            });
        }

        let mut users = Vec::new();
        let mut mixes = Vec::new();
        for c in array(field(d, "wires")?, MAX_AUDIO_CONNECTIONS)? {
            let owner = text(Some(field(c, "owner")?))?;
            if owner == "part" && !taking.contains(&integer(field(c, "part")?, u32::MAX)?) {
                continue;
            }
            if !has(field(c, "from")?)? || !has(field(c, "to")?)? {
                continue;
            }
            let kind = text(Some(field(c, "kind")?))?;
            let from = node_of(field(c, "from")?)?;
            let to = node_of(field(c, "to")?)?;
            let is_user = owner != "part";
            if is_user && (from == GRAPH_INPUT || from == GRAPH_OUTPUT) && (to == GRAPH_INPUT || to == GRAPH_OUTPUT) {
                continue;
            }
            let mut channels = Vec::new();
            for pair in array(field(c, "channels")?, MAX_AUDIO_CHANNELS)? {
                let ends = array(pair, 2)?;
                let [a, b] = ends else { return Err(bad("invalid channel pair")) };
                channels.push((integer(a, MAX_AUDIO_CHANNELS as u32 - 1)?, integer(b, MAX_AUDIO_CHANNELS as u32 - 1)?));
            }
            let level = number(field(c, "level")?)?;
            let pan = number(field(c, "pan")?)?;
            if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                return Err(bad("invalid wire level or pan"));
            }
            let w = Wire {
                kind: if kind == "audio" { WireKind::Audio } else { WireKind::Notes },
                owner: if is_user { WireOwner::User } else { WireOwner::Part },
                from,
                to,
                from_port: integer(field(c, "fromPort")?, u32::MAX)?,
                to_port: integer(field(c, "toPort")?, u32::MAX)?,
                channels,
                level,
                pan,
                mute: boolean(field(c, "mute")?)?,
                solo: boolean(field(c, "solo")?)?,
                zones: zones_from(field(c, "zones")?)?,
                enabled: boolean(field(c, "enabled")?)?,
                ..Wire::default()
            };
            if is_user {
                users.push(w);
            } else {
                mixes.push(w);
            }
        }

        let mut mappings = Vec::new();
        for m in array(field(d, "mappings")?, 4096)? {
            fields(m, &["from", "lane", "to", "param"])?;
            if !has(field(m, "from")?)? || !has(field(m, "to")?)? {
                continue;
            }
            let source = node_of(field(m, "from")?)?;
            let lane = integer(field(m, "lane")?, u32::MAX)?;
            let target = node_of(field(m, "to")?)?;
            let param = integer(field(m, "param")?, u32::MAX)?;
            check_param(target, param)?;
            mappings.push(Mapping { source, lane, target, param });
        }

        let control_list = array(field(d, "controls")?, 4096)?;
        let mut coming = BTreeSet::new();
        loop {
            let mut grew = false;
            for m in control_list {
                let id = integer(field(m, "id")?, u32::MAX)?;
                if coming.contains(&id) {
                    continue;
                }
                let owner = integer(field(m, "part")?, u32::MAX)?;
                let mut comes = whole || (owner != 0 && taking.contains(&owner));
                if !comes && owner == 0 {
                    comes = true;
                    for t in array(field(m, "targets")?, 256)? {
                        match text(Some(field(t, "kind")?))? {
                            "parameter" => comes = comes && has(field(t, "node")?)?,
                            "partLevel" | "partMute" | "sendLevel" => comes = comes && taking.contains(&integer(field(t, "part")?, u32::MAX)?),
                            "control" => comes = comes && coming.contains(&integer(field(t, "control")?, u32::MAX)?),
                            _ => {}
                        }
                    }
                }
                if comes {
                    coming.insert(id);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut control_ids: BTreeMap<u32, u32> = BTreeMap::new();
        let mut next_control = self.controls.next;
        for m in control_list {
            let id = integer(field(m, "id")?, u32::MAX)?;
            if coming.contains(&id) {
                control_ids.insert(id, next_control);
                next_control = next_control.saturating_add(1);
            }
        }
        let mut macros: Vec<Macro> = Vec::new();
        for m in control_list {
            fields(m, &["id", "part", "name", "value", "targets", "source"])?;
            let file_id = integer(field(m, "id")?, u32::MAX)?;
            if !coming.contains(&file_id) {
                continue;
            }
            let value = number(field(m, "value")?)?;
            if !(0.0..=1.0).contains(&value) {
                return Err(bad("invalid control value"));
            }
            let owner = integer(field(m, "part")?, u32::MAX)?;
            let part = if owner == 0 {
                0
            } else {
                *part_ids.get(&owner).ok_or_else(|| bad("a reference to something not in that Performance"))?
            };
            let (mut source_node, mut source_lane) = (0, 0);
            if let Some(source) = m.member("source") {
                if has(field(source, "node")?)? {
                    fields(source, &["node", "lane"])?;
                    source_node = node_of(field(source, "node")?)?;
                    source_lane = integer(field(source, "lane")?, u32::MAX)?;
                }
            }
            let raw_name = text(Some(field(m, "name")?))?;
            let name = next_free(raw_name, |cand| self.controls.list.iter().any(|x| x.name == cand) || macros.iter().any(|x| x.name == cand));
            if name != raw_name {
                notes.push(format!("the control {raw_name} is {name} here"));
            }
            let mut targets = Vec::new();
            for t in array(field(m, "targets")?, 256)? {
                let mut target = MacroTarget::default();
                match text(Some(field(t, "kind")?))? {
                    "parameter" => {
                        target.kind = TargetKind::Parameter;
                        target.node = node_of(field(t, "node")?)?;
                        target.param = integer(field(t, "param")?, u32::MAX)?;
                        check_param(target.node, target.param)?;
                    }
                    "partLevel" | "partMute" => {
                        target.kind = if text(Some(field(t, "kind")?))? == "partLevel" {
                            TargetKind::PartLevel
                        } else {
                            TargetKind::PartMute
                        };
                        let pid = integer(field(t, "part")?, u32::MAX)?;
                        target.part = *part_ids.get(&pid).ok_or_else(|| bad("a reference to something not in that Performance"))?;
                    }
                    "sendLevel" => {
                        return Err(unheld("a send"));
                    }
                    "control" => {
                        target.kind = TargetKind::Macro;
                        let cid = integer(field(t, "control")?, u32::MAX)?;
                        target.macro_id = *control_ids.get(&cid).ok_or_else(|| bad("a reference to something not in that Performance"))?;
                    }
                    "morph" => {
                        let from = integer(field(t, "from")?, u32::MAX)?;
                        let to = integer(field(t, "to")?, u32::MAX)?;
                        let (Some(&f), Some(&g)) = (scene_ids.get(&from), scene_ids.get(&to)) else { continue };
                        target.kind = TargetKind::Morph;
                        target.scene_from = f;
                        target.scene_to = g;
                    }
                    _ => return Err(bad("invalid control target kind")),
                }
                if !rpc::curve_from(field(t, "curve")?, &mut target) {
                    return Err(bad("invalid curve"));
                }
                target.start = number(field(t, "start")?)?;
                target.end = number(field(t, "end")?)?;
                target.relative = boolean(field(t, "relative")?)?;
                target.base = number(field(t, "base")?)?;
                for id in array(field(t, "offIn")?, 256)? {
                    if let Some(&mapped) = scene_ids.get(&integer(id, u32::MAX)?) {
                        target.off_in.push(mapped);
                    }
                }
                targets.push(target);
            }
            let mapped_id = *control_ids.get(&file_id).ok_or_else(|| bad("a reference to something not in that Performance"))?;
            macros.push(Macro { id: mapped_id, part, name, value, targets, source_node, source_lane });
        }
        if control_paths(&macros) > CONTROL_VISITS {
            return Err(bad("a control reaches other controls by more than 4096 paths"));
        }

        let mut untouched = Vec::new();
        if !scene_ids.is_empty() {
            for at in array(field(d, "sceneUntouched")?, 65536)? {
                fields(at, &["node", "param"])?;
                if !has(field(at, "node")?)? {
                    continue;
                }
                let n = node_of(field(at, "node")?)?;
                let param = integer(field(at, "param")?, u32::MAX)?;
                check_param(n, param)?;
                untouched.push((n, param));
            }
        }

        let map_ref = |r: &Value| -> Result<Option<WireRef>, String> {
            if !has(field(r, "from")?)? || !has(field(r, "to")?)? {
                return Ok(None);
            }
            let mut x = wire_ref(r, &node_of)?;
            if x.part != 0 {
                let Some(&mapped) = part_ids.get(&x.part) else { return Ok(None) };
                x.part = mapped;
            }
            if x.send != 0 {
                let Some(&mapped) = part_ids.get(&x.send) else { return Ok(None) };
                x.send = mapped;
            }
            Ok(Some(x))
        };

        let mut scenes: Vec<Scene> = Vec::new();
        for s in scene_list {
            let file_id = integer(field(s, "id")?, u32::MAX)?;
            let Some(&mapped_id) = scene_ids.get(&file_id) else { continue };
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
            let raw_name = text(Some(field(s, "name")?))?;
            let name = next_free(raw_name, |cand| self.scenes.list.iter().any(|x| x.name == cand) || scenes.iter().any(|x| x.name == cand));
            if name != raw_name {
                notes.push(format!("the scene {raw_name} is {name} here"));
            }
            let mut scene = Scene { id: mapped_id, name, ..Scene::default() };
            scene_moves(s, &mut scene)?;
            scene_tempo(s, &mut scene)?;
            scene.scope = scene_scope(field(s, "scope")?)?;
            for n in array(field(s, "off")?, 256)? {
                if has(n)? {
                    scene.off.push(node_of(n)?);
                }
            }
            for r in array(field(s, "offWires")?, MAX_AUDIO_CONNECTIONS)? {
                if let Some(x) = map_ref(r)? {
                    scene.off_wires.push(x);
                }
            }
            for p in array(field(s, "parts")?, 256)? {
                let Some(&mapped_part) = part_ids.get(&integer(field(p, "part")?, u32::MAX)?) else { continue };
                let mut st = PartState {
                    part: mapped_part,
                    level: number(field(p, "level")?)?,
                    pan: number(field(p, "pan")?)?,
                    mute: boolean(field(p, "mute")?)?,
                    solo: boolean(field(p, "solo")?)?,
                    sends: Vec::new(),
                    lanes: Vec::new(),
                    zones: None,
                };
                for x in array(field(p, "sends")?, 256)? {
                    if let Some(&bus) = part_ids.get(&integer(field(x, "bus")?, u32::MAX)?) {
                        st.sends.push((bus, number(field(x, "level")?)?));
                    }
                }
                for l in array(field(p, "lanes")?, 4096)? {
                    st.lanes.push(LaneState {
                        split: integer(field(l, "split")?, u32::MAX)?,
                        lane: integer(field(l, "lane")?, u32::MAX)?,
                        level: number(field(l, "level")?)?,
                        pan: number(field(l, "pan")?)?,
                        mute: boolean(field(l, "mute")?)?,
                        solo: boolean(field(l, "solo")?)?,
                    });
                }
                if p.member("zones").is_some() {
                    st.zones = Some(zones_from(field(p, "zones")?)?);
                }
                scene.parts.push(st);
            }
            for w in array(field(s, "wires")?, MAX_AUDIO_CONNECTIONS)? {
                if let Some(x) = map_ref(w)? {
                    scene.wires.push(WireMix {
                        wire: x,
                        level: number(field(w, "level")?)?,
                        pan: number(field(w, "pan")?)?,
                        mute: boolean(field(w, "mute")?)?,
                        solo: boolean(field(w, "solo")?)?,
                    });
                }
            }
            for v in array(field(s, "values")?, 65536)? {
                fields(v, &["node", "param", "value"])?;
                if has(field(v, "node")?)? {
                    scene.values.push(((node_of(field(v, "node")?)?, integer(field(v, "param")?, u32::MAX)?), number(field(v, "value")?)?));
                }
            }
            for c in array(field(s, "controls")?, 4096)? {
                fields(c, &["control", "value"])?;
                if let Some(&mapped_ctrl) = control_ids.get(&integer(field(c, "control")?, u32::MAX)?) {
                    scene.macros.push((mapped_ctrl, number(field(c, "value")?)?));
                }
            }
            (scene.master_level, scene.master_pan) = master_from(field(s, "master")?)?;
            scenes.push(scene);
        }

        Ok((parts, users, mixes, mappings, macros, untouched, scenes, notes))
    }
}

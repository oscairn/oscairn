// SPDX-License-Identifier: AGPL-3.0-or-later
//! Inspecting and importing parts and scenes from another Performance
//! (`performanceContents` and `importPerformance` in `core/control/src/performance.cpp`).

use super::load::{read_groups,
    array, assignment_from, boolean, check_host_ports, check_note_ports, field, fields, has_param, in_room, input_from, integer, key_from, master_from, memory_refusal, midi_out_from, number,
    apart_sibling_host, off_main, parameter_refs, part_source_from, read_document, read_lock, read_morph, saved_sound, scene_moves, scene_scope, scene_tempo, sibling_stand_in, sound_of,
    stand_in, text, wire_ref, zones_from, Fault, MAX_AUDIO_CHANNELS, MAX_AUDIO_CONNECTIONS,
};
use super::blocks::{blocks_of, read_source, BlockEntry};
use super::super::controls::control_paths;
use super::super::parts::{bus_ways, check_room, split_paths, BUS_VISITS, SPLIT_VISITS};
use super::super::{
    AssignmentKind, AssignmentOverride, InputKind, Lane, LaneState, Macro, MacroTarget, OffMode, Part, PartState, PartUntouchedKind, Scene, Send, Session,
    Split, SplitKind, TargetKind, UntouchedPart, Wire, WireKind, WireMix, WireOwner, WireRef, GRAPH_INPUT, GRAPH_OUTPUT, SPLIT_MARK,
};
use super::{bad, check_item_dependencies, item_dependency, item_load_notices, lv2_path, missing_items_of, saved_item_dependencies, validate_tree, ItemDependency, LockEntry};
use crate::json::Value;
use crate::rpc;
use oscairn_clap_host::state;
use oscairn_engine_core::context::SoundContext;
use oscairn_engine_core::graph::{Host, Mapping};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

const CONTROL_VISITS: usize = 4096;

/// One part listed by `performance.contents`: a Sound's only one has no ID (0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartEntry {
    pub id: u32,
    pub name: String,
    pub bus: bool,
    /// Its engine blocks in signal order.
    pub blocks: Vec<BlockEntry>,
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
    /// The scene it was saved in, 0 for none.
    pub scene: u32,
}

/// Result of `performance.import` (`Control::Imported`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub parts: Vec<u32>,
    pub notes: Vec<String>,
    /// As `Installed::missing_items` (RFC 0052).
    pub missing_items: Vec<ItemDependency>,
}

/// A saved node's key, `node-` and up to seven digits: it names the folder its state is in.
pub(super) fn valid_node_key(key: &str) -> bool {
    key.len() <= 12 && key.strip_prefix("node-").is_some_and(|k| !k.is_empty() && k.bytes().all(|c| c.is_ascii_digit()))
}

fn next_free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    // "Verse" gives "Verse 2", "Scene 3" gives "Scene 4": a name that ends in a number goes on from it (performance.cpp's nextFree).
    let (base, mut n) = match name.rsplit_once(' ') {
        Some((base, tail)) if !tail.is_empty() && tail.len() <= 8 && tail.bytes().all(|c| c.is_ascii_digit()) => (base, tail.parse::<u32>().unwrap_or(1)),
        _ => (name, 1),
    };
    loop {
        n = n.saturating_add(1);
        let candidate = format!("{base} {n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
}

pub(super) fn merge_lock(existing: &mut Vec<LockEntry>, incoming: Vec<LockEntry>) {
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
    /// `Session::performanceContents`: lists the parts, their engine blocks and the scenes of a saved Performance's folder,
    /// or the one part of a Sound's. The blocks only when asked for: the parts are listed of a document whose nodes are damaged.
    pub fn performance_contents(&self, directory: &str, blocks: bool) -> Result<PerformanceContents, String> {
        let (_, doc) = read_source(directory)?;
        let listed = |part: &Value| if blocks { blocks_of(&doc, part) } else { Ok(Vec::new()) };
        let mut out = PerformanceContents::default();
        if let Some(part) = doc.member("part") {
            let name = text(Some(field(field(&doc, "info")?, "name")?))?.to_owned();
            out.parts.push(PartEntry { id: 0, name, bus: false, blocks: listed(part)? });
            return Ok(out);
        }
        for p in array(field(&doc, "parts")?, 256)? {
            let id = integer(field(p, "id")?, u32::MAX)?;
            let name = text(Some(field(p, "name")?))?.to_owned();
            let bus = text(Some(field(field(p, "input")?, "kind")?))? == "bus";
            out.parts.push(PartEntry { id, name, bus, blocks: listed(p)? });
        }
        for s in array(field(&doc, "scenes")?, 256)? {
            let id = integer(field(s, "id")?, u32::MAX)?;
            let name = text(Some(field(s, "name")?))?.to_owned();
            out.scenes.push(SceneEntry { id, name });
        }
        out.scene = doc.member("scene").map_or(Ok(0), |s| integer(s, u32::MAX))?;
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
                "sceneUntouchedParts",
                "scene",
                "controls",
                "assignments",
                "unlinked",
                "physicalControls",
                "input",
                "play",
                "lock",
            ],
        )?;
        let lock = read_lock(d)?;
        if text(d.member("format"))? != "oscairn.performance" || integer(field(d, "version")?, u32::MAX)? != 14 {
            return Err(bad("unsupported format version"));
        }
        check_item_dependencies(d)?;
        let wanted = saved_item_dependencies(d)?;
        self.performance.notices.clear(); // an import's notices replace the last load's, even with no model items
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
                    stack.push(sb);
                }
                if let Some(from) = field(p, "input")?.member("part") {
                    let from = integer(from, u32::MAX)?;
                    if from != 0 {
                        stack.push(from);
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
        let (parts, users, mixes, mappings, macros, untouched, untouched_parts, mut scenes, assignments, mut notes) = match parsed {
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
        let assignments_before = self.physical.assignments.clone();
        let lock_before = self.performance.lock.clone();
        let next_part_before = self.next_part;
        let controls_next_before = self.controls.next;
        let controls_list_before = self.controls.list.clone();
        let scenes_list_before = self.scenes.list.clone();
        let scenes_next_before = self.scenes.next;
        let scenes_untouched_before = self.scenes.untouched.clone();
        let scenes_untouched_parts_before = self.scenes.untouched_parts.clone();
        let applied = (|| -> Result<Vec<u32>, String> {
            check_room(self.parts.len() + parts.len(), self.controls.list.len() + macros.len())?;
            self.parts.extend(parts.iter().cloned());
            for mut w in users {
                w.id = self.next_wire;
                self.next_wire = self.next_wire.saturating_add(1);
                self.wires.push(w);
            }
            self.physical.assignments.extend(assignments); // before the wires: a Sound's own turn its controllers off in its zones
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
            self.sync_wires()?;

            merge_lock(&mut self.performance.lock, lock);
            let mut result_parts = Vec::with_capacity(parts.len());
            for p in &parts {
                self.next_part = self.next_part.max(p.id.saturating_add(1));
                result_parts.push(p.id);
            }
            for m in mappings {
                self.graph.map_param_target(m.source, m.lane, m.target, m.param).map_err(|r| r.0.to_owned())?;
            }
            for m in &macros {
                self.controls.next = self.controls.next.max(m.id.saturating_add(1));
            }
            let arriving_macros = macros.clone();
            self.controls.list.extend(macros);
            self.note_bases();
            self.settle_lanes(&arriving_macros);
            self.scenes.untouched.extend(untouched);
            for u in untouched_parts {
                if !self.scenes.untouched_parts.contains(&u) {
                    self.scenes.untouched_parts.push(u);
                }
            }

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
            self.controller.invalidate();
            self.staged = true;
            self.commit()?;
            Ok(result_parts)
        })();
        let result_parts = match applied {
            Ok(result_parts) => result_parts,
            Err(e) => {
                self.parts = parts_before;
                self.wires = wires_before;
                self.next_wire = next_wire_before;
                self.physical.assignments = assignments_before;
                self.performance.lock = lock_before;
                self.next_part = next_part_before;
                self.controls.next = controls_next_before;
                self.controls.list = controls_list_before;
                self.scenes.list = scenes_list_before;
                self.scenes.next = scenes_next_before;
                self.scenes.untouched = scenes_untouched_before;
                self.scenes.untouched_parts = scenes_untouched_parts_before;
                let _ = self.sync_wires();
                for &n in &added {
                    self.wires.retain(|w| w.from != n && w.to != n);
                    self.drop_node(n);
                }
                self.note_bases();
                self.controller.invalidate();
                let _ = self.graph.commit(false);
                self.staged = false;
                return Err(e);
            }
        };
        notes.shrink_to_fit();
        let lib = self.library()?;
        let missing_items = missing_items_of(wanted, &lib.types, lib.all_items());
        Ok(Imported { parts: result_parts, notes, missing_items })
    }

    /// Session::adopt: a host made here as a node.
    pub(super) fn adopt(&mut self, name: &str, host: Arc<Host>) -> Result<u32, String> {
        let n = self.graph.add_host(host)?;
        self.nodes.insert(n, name.to_owned());
        self.observe(n);
        self.staged = true;
        Ok(n)
    }

    /// Every sound asset a saved node requires must resolve; an optional one that does not is a notice.
    pub(super) fn check_assets(&mut self, node: &Value) -> Result<(), String> {
        let Some(assets) = node.member("assets") else { return Ok(()) };
        for asset in array(assets, 65536)? {
            fields(asset, &["library", "path", "sha256", "optional"])?;
            let of = |k: &str| text(Some(field(asset, k)?));
            let (library, path, sha256) = (of("library")?, of("path")?, of("sha256")?);
            let optional = asset.member("optional").is_some() && boolean(field(asset, "optional")?)?;
            if item_dependency(library, path, sha256, optional)?.is_some() {
                continue; // the load rule reports model items
            }
            if let Err(e) = self.resolve_asset(library, path, sha256) {
                if !optional {
                    return Err(bad(format!("missing sound asset: {e}")));
                }
                let name = text(Some(field(node, "name")?))?;
                self.performance.notices.push(format!("{name}: optional {path} unavailable, so it plays without it: {e}"));
            }
        }
        Ok(())
    }

    /// The import's nodes, a plugin version not here played by a newer one that sounds the same, as `read_value` has it.
    pub(super) fn add_imported_nodes(
        &mut self,
        d: &Value,
        root: &Path,
        added: &mut Vec<u32>,
        only: Option<&BTreeSet<String>>,
    ) -> Result<BTreeMap<String, u32>, String> {
        let Some(newer) = self.with_newer(root, d, &mut Default::default())? else { return self.add_nodes_as_named(d, root, added, only) };
        let notices = self.performance.notices.len();
        match self.add_nodes_as_named(&newer, root, added, only) {
            // Not a refusal for the budget ("adding ...": within_budget), which is the same answer either way.
            Err(e) if !memory_refusal(&e) && !e.starts_with("adding ") => {
                eprintln!("oscairn: {} does not import with newer plugin versions, so it is read with those it names: {e}", root.display());
                added.clear();
                self.performance.notices.truncate(notices);
                self.add_nodes_as_named(d, root, added, only)
            }
            done => done,
        }
    }

    fn add_nodes_as_named(
        &mut self,
        d: &Value,
        root: &Path,
        added: &mut Vec<u32>,
        only: Option<&BTreeSet<String>>,
    ) -> Result<BTreeMap<String, u32>, String> {
        let refs = parameter_refs(d)?;
        let no_refs = BTreeSet::new();
        let mut ids = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let nodes = array(field(d, "nodes")?, 256)?;
        // RFC 0045's plugin groups: each plugin placed with those its audio would be rendered with, so a policy grouping
        // them (compute.workers) puts them in one process.
        let placed = super::load::document_placement(nodes, array(field(d, "wires")?, super::load::MAX_AUDIO_CONNECTIONS)?, self.placement_policy().share_samples)?;
        let mut keep = only.cloned().unwrap_or_default();
        if only.is_some() {
            for node in nodes {
                let key = text(Some(field(node, "key")?))?;
                if keep.contains(key) {
                    keep.insert(text(Some(field(node, "engine")?))?.to_owned());
                }
            }
        }
        // The load rule's notices for the nodes this import takes, before any optional asset's, as the C++ orders them.
        if !saved_item_dependencies(d)?.is_empty() {
            let notices = {
                let lib = self.library()?;
                item_load_notices(d, &lib.types, lib.all_items(), only.is_some().then_some(&keep))?
            };
            self.performance.notices.extend(notices);
        }
        // Every required sound asset must resolve before any plugin loads.
        for node in nodes {
            if only.is_some() && !keep.contains(text(Some(field(node, "key")?))?) {
                continue;
            }
            self.check_assets(node)?;
        }
        let result = (|| -> Result<(), String> {
            for siblings in [false, true] {
                for node in nodes {
                    fields(
                        node,
                        &["key", "name", "plugin", "engine", "inputs", "outputs", "noteInputs", "noteOutputs", "assets", "enabled", "offMode", "role", "sound", "itemChoices", "pinned"],
                    )?;
                    let key = text(node.member("key"))?;
                    let engine = text(node.member("engine"))?;
                    let _placement = oscairn_engine_core::PlacementScope::new(placed.get(key).cloned().unwrap_or_default());
                    if (key != engine) != siblings {
                        continue;
                    }
                    if only.is_some() && !keep.contains(key) {
                        continue;
                    }
                    if !valid_node_key(key) || !seen.insert(key.to_owned()) {
                        return Err(bad("invalid or duplicate node key"));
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
                    let raw_name = text(node.member("name"))?;
                    let name = if raw_name.is_empty() {
                        String::new()
                    } else {
                        next_free(raw_name, |cand| self.nodes.values().any(|n| n == cand))
                    };
                    let snapshot = root.join("nodes").join(key);
                    let node_refs = refs.get(key).unwrap_or(&no_refs);
                    let shared = sound_of(node)?.is_some(); // RFC 0021 slice 3
                    let named = |n: &Value, k: &str| text(n.member(k)).map(str::to_owned);
                    let mut alone = !siblings && !shared && Self::shares_parts() && !off_main(d, node, key)?;
                    for other in nodes {
                        alone = alone && (named(other, "key")? == key || named(other, "engine")? != key);
                    }
                    let joined = if alone { self.join_playing(node, &snapshot)? } else { None };
                    // A sound of an instance that plays here has its saved state already.
                    let alone_joined = joined.is_some();
                    let mut restored = alone_joined;
                    let n = if let Some(context) = joined {
                        self.adopt(&name, Arc::new(Host::Context(context)))?
                    } else if siblings {
                        let Some(&first) = ids.get(engine) else { return Err(bad("missing shared engine root")) };
                        if shared {
                            let host = self.graph.node(first).map(|n| n.host.clone()).ok_or("no such node")?;
                            let room = self.open_memory_room();
                            let (host, done) = apart_sibling_host(node, &snapshot, &host, node_refs, room, &self.hosts.bundled_plugins)?;
                            restored = done;
                            self.adopt(&name, host)?
                        } else {
                            match self.add_effect_context(&name, first) {
                                Ok(n) => n,
                                Err(e) => self.adopt(&name, sibling_stand_in(node, &snapshot, node_refs, &e, &self.hosts.bundled_plugins)?)?,
                            }
                        }
                    } else {
                        let saved = self.saved_build(path);
                        let mut reason = self.not_installed(path, saved.as_deref());
                        let mut found = None;
                        for i in 0..3 {
                            let candidate = match i {
                                0 => saved.clone(),
                                1 => Session::stored_plugin(format, id, version),
                                _ => self.bundled_plugin(format, id), // the folder read only when needed
                            };
                            let Some(candidate) = candidate.filter(|c| c.exists()) else { continue };
                            let at = candidate.to_string_lossy().into_owned();
                            match self.load_instance(&name, &at, id) {
                                Ok(n) => {
                                    self.within_budget(n, &name)?; // a refusal, not a plugin that is not here
                                    let have = self.graph.node(n).map(|x| x.host.descriptor(|d| d.version.to_string_lossy().into_owned())).unwrap_or_default();
                                    if have == version {
                                        found = Some(n);
                                        break;
                                    }
                                    self.drop_node(n);
                                    reason = format!("version {have} installed");
                                }
                                Err(e) if memory_refusal(&e) => return Err(e),
                                Err(e) => reason = e,
                            }
                        }
                        match found {
                            Some(n) => n,
                            None => self.adopt(&name, Arc::new(stand_in(node, &snapshot, node_refs, &reason, false, &self.hosts.bundled_plugins)?))?,
                        }
                    };
                    added.push(n);
                    let host = self.graph.node(n).map(|x| x.host.clone()).ok_or("no such node")?;
                    if host.descriptor(|d| d.id.to_string_lossy() != id) {
                        return Err(bad(format!("saved plugin does not match the loaded plugin: {name}")));
                    }
                    let others: Vec<u32> = self.nodes.keys().copied().filter(|&x| x != n).collect();
                    let room = self.memory_room(&self.graph, &others); // RFC 0025: its saved state may declare what the budget leaves
                    if !restored {
                        if shared && SoundContext::bus_parameter(&host).is_some() {
                            let context = in_room(&host, room, || saved_sound(node, &snapshot, Some(&host), None).map_err(Fault::text))?;
                            self.graph.share(n, Arc::new(Host::Context(context)))?;
                        } else {
                            let from = snapshot.to_string_lossy().into_owned();
                            crate::local_socket::load_window(self, || in_room(&host, room, || super::pool::load(&host, &from))).map_err(|f| f.message)?;
                        }
                    }
                    let ported = self.graph.node(n).map(|x| x.host.clone()).ok_or("no such node")?;
                    let ported = ported.context().filter(|_| alone_joined).map_or(ported.clone(), |c| c.engine.host.clone()); // saved alone: its plugin's ports
                    check_host_ports(d, node, &ported)?;
                    if !check_note_ports(node, &ported)? {
                        return Err(bad("note port layout changed"));
                    }
                    if !boolean(field(node, "enabled")?)? {
                        self.disabled.insert(n);
                        self.rung_out.insert(n); // off, and never sounded here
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
                    let choices = super::item_choices_of(node)?;
                    if !choices.is_empty() {
                        self.item_choices.insert(n, choices);
                    }
                    self.observe(n);
                    ids.insert(key.to_owned(), n);
                }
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
    ) -> Result<(Vec<Part>, Vec<Wire>, Vec<Wire>, Vec<Mapping>, Vec<Macro>, Vec<(u32, u32)>, Vec<UntouchedPart>, Vec<Scene>, Vec<AssignmentOverride>, Vec<String>), String> {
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

        let parse_chain = |list: &Value| -> Result<Vec<u32>, String> {
            let mut out = Vec::new();
            for n in array(list, 256)? {
                if matches!(n, Value::Object(_)) {
                    fields(n, &["split"])?;
                    let split = integer(field(n, "split")?, u32::MAX)?;
                    if split == 0 || split >= SPLIT_MARK {
                        return Err(bad("invalid split entry"));
                    }
                    out.push(SPLIT_MARK | split);
                } else {
                    out.push(node_of(n)?);
                }
            }
            Ok(out)
        };
        let node_or_zero = |v: &Value| -> Result<u32, String> {
            if matches!(v, Value::Null) { Ok(0) } else { node_of(v) }
        };
        let mut parts = Vec::new();
        for p in part_list {
            let file_id = integer(field(p, "id")?, u32::MAX)?;
            if !taking.contains(&file_id) {
                continue;
            }
            fields(p, &["id", "name", "input", "chain", "splits", "groups", "output", "bus", "sends", "level", "pan", "mute", "solo", "midiOut", "key", "from"])?;
            let name = text(Some(field(p, "name")?))?.to_owned();
            let mut input = input_from(field(p, "input")?)?;
            if input.part != 0 {
                input.part = *part_ids.get(&input.part).ok_or_else(|| bad("a reference to something not in that Performance"))?;
            }
            let midi_out = midi_out_from(field(p, "midiOut")?)?;
            let key = match field(p, "key")? {
                Value::Null => None,
                k => Some(key_from(k)?),
            };
            if input.kind == InputKind::Audio && !self.graph.input_ports().iter().any(|p| p.id == input.port) {
                let Some(first) = self.graph.input_ports().first() else {
                    return Err(bad(format!("{name} listens to an audio input this device does not have")));
                };
                notes.push(format!("{name} listens to the first audio input: this device has no input {}", input.port));
                input.port = first.id;
            }
            let mut output = integer(field(p, "output")?, u32::MAX)?;
            if !outputs.contains(&output) {
                if let Some(&first_out) = outputs.first() {
                    notes.push(format!("{name} plays to the first output: this device has no output {output}"));
                    output = first_out;
                }
            }
            let chain = parse_chain(field(p, "chain")?)?;
            let mut splits = Vec::new();
            for sp in array(field(p, "splits")?, 256)? {
                fields(sp, &["id", "kind", "splitter", "joiner", "lanes"])?;
                let id = integer(field(sp, "id")?, u32::MAX)?;
                let kind_name = text(Some(field(sp, "kind")?))?;
                let kind = SplitKind::named(kind_name).ok_or_else(|| bad("invalid split kind"))?;
                let splitter = node_or_zero(field(sp, "splitter")?)?;
                let joiner = node_or_zero(field(sp, "joiner")?)?;
                let mut lanes = Vec::new();
                for l in array(field(sp, "lanes")?, 16)? {
                    fields(l, &["chain", "zones", "level", "pan", "mute", "solo", "port"])?;
                    let chain = parse_chain(field(l, "chain")?)?;
                    let zones = zones_from(field(l, "zones")?)?;
                    let has_port = l.member("port").is_some();
                    if has_port != (kind == SplitKind::Ports) {
                        return Err(bad("a ports split's lanes, and only they, name a port"));
                    }
                    let port = if has_port { integer(field(l, "port")?, u32::MAX)? } else { 0 };
                    let level = number(field(l, "level")?)?;
                    let pan = number(field(l, "pan")?)?;
                    let mute = boolean(field(l, "mute")?)?;
                    let solo = boolean(field(l, "solo")?)?;
                    if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                        return Err(bad("invalid lane level or pan"));
                    }
                    lanes.push(Lane { chain, zones, port, level, pan, mute, solo });
                }
                if kind == SplitKind::Ports {
                    if splitter == 0 {
                        return Err(bad("a split is missing its nodes"));
                    }
                    let outputs = self
                        .graph
                        .node(splitter)
                        .map(|n| n.host.ports(false, |ports| ports.iter().map(|p| p.id).collect::<Vec<_>>()))
                        .unwrap_or_default();
                    let mut used = BTreeSet::new();
                    for lane in &lanes {
                        if !used.insert(lane.port) || !outputs.contains(&lane.port) {
                            return Err(bad("a ports split's lane on an unknown or repeated port"));
                        }
                    }
                }
                splits.push(Split { id, kind, splitter, joiner, lanes });
            }
            let groups = read_groups(p.member("groups"), &chain, &splits, &node_of)?;
            let bus = integer(field(p, "bus")?, u32::MAX)?;
            let bus = if bus == 0 { 0 } else { *part_ids.get(&bus).ok_or_else(|| bad("a reference to something not in that Performance"))? };
            let mut sends = Vec::new();
            for s in array(field(p, "sends")?, 256)? {
                fields(s, &["bus", "level"])?;
                let bus = integer(field(s, "bus")?, u32::MAX)?;
                let send = Send {
                    bus: *part_ids.get(&bus).ok_or_else(|| bad("a reference to something not in that Performance"))?,
                    level: number(field(s, "level")?)?,
                };
                if send.level < 0.0 {
                    return Err(bad("invalid send level"));
                }
                sends.push(send);
            }
            let level = number(field(p, "level")?)?;
            let pan = number(field(p, "pan")?)?;
            let mute = boolean(field(p, "mute")?)?;
            let solo = boolean(field(p, "solo")?)?;
            if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                return Err(bad("invalid part level or pan"));
            }
            let from = match field(p, "from")? {
                Value::Null => Default::default(),
                f => part_source_from(f)?,
            };
            let mapped_id = *part_ids.get(&file_id).ok_or_else(|| bad("a reference to something not in that Performance"))?;
            parts.push(Part {
                id: mapped_id,
                name,
                input,
                chain,
                splits,
                output,
                bus,
                level,
                pan,
                mute,
                solo,
                sends,
                from,
                midi_out,
                key,
                groups,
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
            fields(m, &["id", "part", "name", "value", "targets", "source", "morph"])?;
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
                        target.kind = TargetKind::SendLevel;
                        let pid = integer(field(t, "part")?, u32::MAX)?;
                        target.part = *part_ids.get(&pid).ok_or_else(|| bad("a reference to something not in that Performance"))?;
                        let bus = integer(field(t, "bus")?, u32::MAX)?;
                        target.bus = *part_ids.get(&bus).ok_or_else(|| bad("a reference to something not in that Performance"))?;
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
                    "tempo" => target.kind = TargetKind::Tempo,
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
            if let Some(list) = m.member("morph") {
                if part == 0 || !targets.is_empty() || macros.iter().any(|x| x.morph && x.part == part) {
                    return Err(bad("invalid morph"));
                }
                targets = read_morph(list, &self.graph, node_of)?;
            }
            let mapped_id = *control_ids.get(&file_id).ok_or_else(|| bad("a reference to something not in that Performance"))?;
            macros.push(Macro { id: mapped_id, part, name, value, targets, source_node, source_lane, morph: m.member("morph").is_some() });
        }
        for g in parts.iter_mut().flat_map(|p: &mut Part| &mut p.groups) {
            g.knobs = g.knobs.iter().filter_map(|k| control_ids.get(k).copied()).collect();
        }
        if control_paths(&macros) > CONTROL_VISITS {
            return Err(bad("a control reaches other controls by more than 4096 paths"));
        }
        if bus_ways(&parts) > BUS_VISITS {
            return Err(bad("a bus reaches other buses by more than 256 ways"));
        }
        if split_paths(&self.graph, &parts, &self.disabled, &self.off_modes) > SPLIT_VISITS {
            return Err(bad("a part's splits make more than 4096 paths"));
        }

        let mut untouched = Vec::new();
        let mut untouched_parts = Vec::new();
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
            if let Some(list) = d.member("sceneUntouchedParts") {
                for at in array(list, 512)? {
                    fields(at, &["part", "kind"])?;
                    let file_part = integer(field(at, "part")?, u32::MAX)?;
                    let kind = PartUntouchedKind::from_name(text(Some(field(at, "kind")?))?)
                        .ok_or_else(|| bad("invalid untouched part kind"))?;
                    let Some(&mapped_part) = part_ids.get(&file_part) else {
                        continue;
                    };
                    let u = UntouchedPart { part: mapped_part, kind };
                    if !untouched_parts.contains(&u) {
                        untouched_parts.push(u);
                    }
                }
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

        // The physical controls: a part's Sound's own come with it; the Performance's with a whole import, each control
        // that plays nothing of this Performance's own already. What names something not taken is left out.
        let mut assignments: Vec<AssignmentOverride> = Vec::new();
        let mut kept = BTreeSet::new();
        for a in array(field(d, "assignments")?, 4096)? {
            let gone = Cell::new(false);
            let mut o = assignment_from(a, &|n| if has(n)? { node_of(n) } else { gone.set(true); Ok(0) })?;
            let own = o.part != 0;
            if gone.get() || (!own && !whole) {
                continue;
            }
            let t = &mut o.target;
            let mapped = |ids: &BTreeMap<u32, u32>, id: u32| ids.get(&id).copied();
            let to = match t.kind {
                AssignmentKind::Parameter => {
                    check_param(t.node, t.param)?;
                    Some((0, t.param))
                }
                AssignmentKind::Control => mapped(&control_ids, t.id).map(|id| (id, 0)),
                AssignmentKind::PartLevel | AssignmentKind::PartMute | AssignmentKind::PartPan => mapped(&part_ids, t.id).map(|id| (id, 0)),
                AssignmentKind::SendLevel => mapped(&part_ids, t.id).zip(mapped(&part_ids, t.param)),
                AssignmentKind::Scene if t.id != 0 => mapped(&scene_ids, t.id).map(|id| (id, 0)),
                AssignmentKind::None
                | AssignmentKind::Scene
                | AssignmentKind::Panic
                | AssignmentKind::Bypass
                | AssignmentKind::Transport => Some((t.id, t.param)),
                AssignmentKind::RoleOffset => None,
            };
            let (Some(to), Some(part)) = (to, if own { mapped(&part_ids, o.part) } else { Some(0) }) else { continue };
            ((t.id, t.param), o.part) = (to, part);
            if !own && self.physical.assignments.iter().any(|x| x.part == 0 && x.control == o.control) {
                if kept.insert(o.control.clone()) {
                    notes.push(format!("{} plays what it did here", o.control));
                }
                continue;
            }
            if !assignments.iter().any(|x| x.control == o.control && x.part == o.part && (own || x.target == o.target)) {
                assignments.push(o);
            }
        }

        Ok((parts, users, mixes, mappings, macros, untouched, untouched_parts, scenes, assignments, notes))
    }
}

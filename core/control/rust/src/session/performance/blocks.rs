// SPDX-License-Identifier: AGPL-3.0-or-later
//! Engine blocks (#17): one plugin of a part's chain. A new block starts from its engine's init Sound, and a block of
//! another Performance or Sound comes as a plain copy, as if it had been made here and given those settings: its plugin at
//! its version, state, parameters, sound and samples; not its mappings, controls, sends, wires, role or scenes.

use super::import::valid_node_key;
use super::load::{array, field, integer, join_engine, memory_refusal, number, read_document_file, read_lock, scene_scope, text};
use super::{bad, item_choices_of, item_dependencies_of, lv2_path, missing_items_of, validate_tree, ItemDependency};
use crate::json::Value;
use crate::session::packages_read::{read_recorded, RECORDED_MUTEX};
use crate::session::scenes::PARAMETERS;
use crate::session::{ChainPlace, Part, Session, TargetKind, WireOwner};
use oscairn_clap_host::state;
use oscairn_engine_core::graph::Host;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

/// One engine block listed by `performance.contents`: `id` names it to `performance.importBlock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntry {
    pub id: String,
    pub name: String,
    pub plugin: String,
    pub version: String,
}

/// Where in a part an imported block goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockPlace {
    /// Into the part's chain, or a lane's, at an index (its length appends).
    At(u32, ChainPlace),
    /// In the place of this node, which is removed.
    Replacing(u32),
}

/// Result of `performance.importBlock`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportedBlock {
    pub node: u32,
    pub notes: Vec<String>,
    /// As `Imported::missing_items` (RFC 0052).
    pub missing_items: Vec<ItemDependency>,
}

/// Result of `graph.add`: the node, the init Sound it started from (empty: its engine has none), and why that did not load.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewBlock {
    pub node: u32,
    pub init: String,
    pub notice: String,
}

/// An engine's init Sound: its library ID, its one saved node and that node's state folder.
struct Init {
    sound: String,
    node: Value,
    state: PathBuf,
}

/// The folder of a Performance or a Sound, and its document.
pub(super) fn read_source(directory: &str) -> Result<(PathBuf, Value), String> {
    if directory.is_empty() || directory.contains('\0') {
        return Err(bad("invalid directory"));
    }
    let at = Path::new(directory);
    let root = std::fs::canonicalize(at).map_err(|e| state::std_fs_error("canonical", &e, &[at, Path::new("")]).message)?;
    let performance = root.join("performance.json");
    let sound = root.join("sound.json");
    let (file, format, version) = if !performance.exists() && sound.exists() { (sound, "oscairn.sound", 9) } else { (performance, "oscairn.performance", 14) };
    let doc = read_document_file(&file)?;
    if text(doc.member("format"))? != format || integer(field(&doc, "version")?, u32::MAX)? != version {
        return Err(bad("unsupported format version"));
    }
    super::check_item_dependencies(&doc)?;
    Ok((root, doc))
}

/// A saved part's engine blocks in signal order, those in its splits' lanes included; not a split's own Split and Join.
pub(super) fn blocks_of(doc: &Value, part: &Value) -> Result<Vec<BlockEntry>, String> {
    let nodes = array(field(doc, "nodes")?, 256)?;
    let splits = array(field(part, "splits")?, 256)?;
    let mut out: Vec<BlockEntry> = Vec::new();
    let mut opened = BTreeSet::new(); // a split inside itself is listed once
    let mut ahead: Vec<&Value> = array(field(part, "chain")?, 256)?.iter().rev().collect();
    while let Some(entry) = ahead.pop() {
        if let Some(id) = entry.member("split") {
            let id = integer(id, u32::MAX)?;
            if !opened.insert(id) {
                continue;
            }
            for split in splits {
                if integer(field(split, "id")?, u32::MAX)? != id {
                    continue;
                }
                for lane in array(field(split, "lanes")?, 16)?.iter().rev() {
                    ahead.extend(array(field(lane, "chain")?, 256)?.iter().rev());
                }
                if text(Some(field(split, "kind")?))? == "ports" {
                    ahead.push(field(split, "splitter")?); // the plugin whose outputs the lanes play
                }
            }
            continue;
        }
        let key = text(Some(entry))?;
        for node in nodes {
            if text(Some(field(node, "key")?))? == key && !out.iter().any(|b| b.id == key) {
                let plugin = field(node, "plugin")?;
                let of = |v: &Value, k: &str| Ok::<_, String>(text(Some(field(v, k)?))?.to_owned());
                out.push(BlockEntry { id: key.to_owned(), name: of(node, "name")?, plugin: of(plugin, "id")?, version: of(plugin, "version")? });
            }
        }
    }
    Ok(out)
}

/// A block's parameter values as one of its Performance's scenes recalls them: none where that scene leaves parameters alone.
fn scene_values(doc: &Value, scene: u32, block: &str) -> Result<Vec<(u32, f64)>, String> {
    let scenes = doc.member("scenes").map_or(Ok(&[][..]), |s| array(s, 256))?;
    let mut out = Vec::new();
    for s in scenes {
        if integer(field(s, "id")?, u32::MAX)? != scene {
            continue;
        }
        if scene_scope(field(s, "scope")?)? & PARAMETERS != 0 {
            for v in array(field(s, "values")?, 65536)? {
                if text(Some(field(v, "node")?))? == block {
                    out.push((integer(field(v, "param")?, u32::MAX)?, number(field(v, "value")?)?));
                }
            }
        }
        return Ok(out);
    }
    Err(bad(format!("no scene {scene} there")))
}

/// Where a node is in a part: the chain and its index there.
fn place_of(part: &Part, node: u32) -> Option<(u32, ChainPlace)> {
    let at = |chain: &[u32]| chain.iter().position(|&n| n == node).and_then(|i| u32::try_from(i).ok());
    if let Some(i) = at(&part.chain) {
        return Some((i, ChainPlace::default()));
    }
    part.splits.iter().find_map(|s| (0..).zip(&s.lanes).find_map(|(lane, l)| at(&l.chain).map(|i| (i, ChainPlace { split: s.id, lane }))))
}

impl Session {
    /// Copies one block of the Performance or Sound in `directory` into a part, as it was saved or, with `scene`, with that
    /// scene's parameter values. One undo step; a refusal leaves everything as it was.
    pub fn import_block(&mut self, directory: &str, block: &str, scene: Option<u32>, part: u32, to: BlockPlace) -> Result<ImportedBlock, String> {
        if self.staged {
            return Err(bad("commit staged graph edits before importing"));
        }
        let target = self.find_part(part)?;
        let (index, place, old) = match to {
            BlockPlace::At(index, place) => (index, place, None),
            BlockPlace::Replacing(node) => {
                let (index, place) = place_of(target, node).ok_or("the node is not in this part")?;
                (index + 1, place, Some(node))
            }
        };
        let (root, doc) = read_source(directory)?;
        validate_tree(&root)?;
        let listed = match doc.member("part") {
            Some(sound) => blocks_of(&doc, sound)?,
            None => array(field(&doc, "parts")?, 256)?.iter().map(|p| blocks_of(&doc, p)).collect::<Result<Vec<_>, _>>()?.concat(),
        };
        let entry = listed.into_iter().find(|b| b.id == block).ok_or_else(|| bad(format!("no block {block} there")))?;
        let values = scene.map_or(Ok(Vec::new()), |s| scene_values(&doc, s, block))?;
        self.begin_together(&format!("Import {}", if entry.name.is_empty() { &entry.plugin } else { &entry.name }));
        let result = self.place_block(&root, &doc, &entry, &values, part, (index, place), old);
        self.end_together();
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn place_block(
        &mut self,
        root: &Path,
        doc: &Value,
        entry: &BlockEntry,
        values: &[(u32, f64)],
        part: u32,
        at: (u32, ChainPlace),
        old: Option<u32>,
    ) -> Result<ImportedBlock, String> {
        let node = array(field(doc, "nodes")?, 256)?.iter().find(|n| text(n.member("key")).is_ok_and(|k| k == entry.id));
        let node = node.ok_or_else(|| bad("invalid part"))?;
        let wanted = item_dependencies_of(&Value::Object(vec![("nodes".to_owned(), Value::Array(vec![node.clone()]))]))?;
        let lock = read_lock(doc)?;

        // What the reader says of this block goes to who asked for it; the open Performance's own notices stay.
        let notices = std::mem::take(&mut self.performance.notices);
        let mut added = Vec::new();
        let ids = self.add_imported_nodes(doc, root, &mut added, Some(&BTreeSet::from([entry.id.clone()])));
        let mut notes = std::mem::replace(&mut self.performance.notices, notices);
        let n = ids?.get(&entry.id).copied().ok_or_else(|| bad("invalid part"))?;

        let (parts, wires) = (self.parts.clone(), self.wires.clone());
        let placed = (|| -> Result<(), String> {
            let missing = self.graph.node(n).map(|x| x.host.failure()).unwrap_or_default();
            if !missing.is_empty() {
                return Err(bad(format!("{} {} cannot be imported: {missing}", entry.plugin, entry.version)));
            }
            for &other in added.iter().filter(|&&a| a != n) {
                self.drop_node(other); // the first node of the engine it shared, which the engine outlives
            }
            // Its place there, not its settings: whether it was on, how it was off and its role.
            self.disabled.remove(&n);
            self.rung_out.remove(&n);
            self.off_modes.remove(&n);
            self.roles.remove(&n);
            self.insert_into_part(part, at.0, n, at.1)?;
            if let Some(old) = old {
                notes.extend(self.replaced_notes(old));
                // In the old one's group too, at its edge as well.
                for g in self.parts.iter_mut().flat_map(|p| &mut p.groups).filter(|g| g.entries.contains(&old)) {
                    g.entries.push(n);
                }
                self.remove(old, false)?;
            }
            Ok(())
        })();
        if let Err(e) = placed {
            (self.parts, self.wires) = (parts, wires);
            for &a in &added {
                self.drop_node(a);
            }
            let _ = self.sync_wires();
            let _ = self.graph.commit(false);
            self.staged = false;
            return Err(e);
        }
        super::import::merge_lock(&mut self.performance.lock, lock.into_iter().filter(|l| l.id == entry.plugin && l.version == entry.version).collect());
        for &(param, value) in values {
            let _ = self.apply_value(n, param, value, false); // one the plugin no longer has, or only reports, is left out
        }
        self.staged = true;
        self.commit()?;
        let lib = self.library()?;
        let missing_items = missing_items_of(wanted, &lib.types, lib.all_items());
        Ok(ImportedBlock { node: n, notes, missing_items })
    }

    /// What goes with a node another takes the place of: the player's wires on it and the control targets on its parameters.
    fn replaced_notes(&self, old: u32) -> Vec<String> {
        let name = |n: u32, end: &str| self.nodes.get(&n).cloned().unwrap_or_else(|| end.to_owned());
        let wires = self.wires.iter().filter(|w| w.owner == WireOwner::User && (w.from == old || w.to == old));
        let controls = self.controls.list.iter().filter(|c| c.targets.iter().any(|t| t.kind == TargetKind::Parameter && t.node == old));
        wires
            .map(|w| format!("the wire from {} to {} was removed", name(w.from, "the input"), name(w.to, "the output")))
            .chain(controls.map(|c| format!("{}: a target on the old plugin was removed", c.name)))
            .collect()
    }

    /// `graph.add`: a plugin as a new block, started from its engine's init Sound where its package has one. One whose init
    /// does not load starts as the plugin does by itself, and says so.
    pub fn add_block(&mut self, name: &str, path: &str, plugin_id: &str) -> Result<NewBlock, String> {
        // With sharing asked for, a sound of an instance playing here: the init Sound joins it, as a loaded Sound does.
        let playing = self.sharing_source(path, plugin_id).and_then(|source| Some((source, self.init_sound(source)?)));
        let node = if let Some((source, init)) = playing {
            match self.join_init(name, source, &init) {
                Ok(Some(node)) => return Ok(NewBlock { node, init: init.sound, notice: String::new() }),
                Err(why) if memory_refusal(&why) => return Err(why),
                _ => self.add_instance(name, path, plugin_id)?,
            }
        } else {
            self.add(name, path, plugin_id)?
        };
        let Some(init) = self.init_sound(node) else { return Ok(NewBlock { node, ..NewBlock::default() }) };
        match self.start_from(node, &init) {
            Ok(()) => {
                self.within_budget(node, name)?; // its samples are loaded now
                Ok(NewBlock { node, init: init.sound, notice: String::new() })
            }
            Err(why) => {
                self.drop_node(node); // it may have taken half of the state
                if memory_refusal(&why) {
                    return Err(why);
                }
                let node = self.add(name, path, plugin_id)?;
                Ok(NewBlock { node, init: String::new(), notice: format!("Its init Sound did not load, so it starts without it: {why}") })
            }
        }
    }

    /// The init Sound of a node's engine: in the library `<package>.init`, a required part of the package its plugin came
    /// with at this version, the Sound holding that plugin alone; of several the one named Init, else the first by name.
    fn init_sound(&mut self, node: u32) -> Option<Init> {
        let (plugin, version, path) = self.graph.node(node)?.host.descriptor(|d| {
            (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned())
        });
        let format = if lv2_path(&path) { "lv2" } else { "clap" };
        let recorded = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(PoisonError::into_inner);
            read_recorded().ok()?.0
        };
        let libraries: Vec<String> = recorded
            .into_iter()
            .filter(|r| r.plugins.iter().any(|(f, i, v)| f == format && *i == plugin && *v == version))
            .map(|r| (format!("{}.init", r.package.id), r.package.parts))
            .filter(|(id, parts)| parts.iter().any(|q| q.kind == "library" && q.role == "required" && q.id == *id))
            .map(|(id, _)| id)
            .collect();
        if libraries.is_empty() {
            return None;
        }
        let mut sounds: Vec<_> = self.library().ok()?.items().iter().filter(|i| i.kind == "sound" && libraries.contains(&i.library)).cloned().collect();
        sounds.sort_by(|a, b| (a.name != "Init", &a.name, &a.id).cmp(&(b.name != "Init", &b.name, &b.id)));
        sounds.into_iter().find_map(|sound| {
            let (root, doc) = read_source(&sound.path).ok()?;
            let [node] = array(doc.member("nodes")?, 256).ok()? else { return None };
            let key = text(node.member("key")).ok().filter(|k| valid_node_key(k))?;
            (text(node.member("plugin")?.member("id")).ok()? == plugin).then(|| Init { sound: sound.id, node: node.clone(), state: root.join("nodes").join(key) })
        })
    }

    /// An init Sound's state given to a node just added.
    fn start_from(&mut self, node: u32, init: &Init) -> Result<(), String> {
        validate_tree(&init.state)?;
        self.check_assets(&init.node)?;
        let choices = item_choices_of(&init.node)?;
        let host = self.graph.node(node).map(|x| x.host.clone()).ok_or("no such node")?;
        let others: Vec<u32> = self.nodes.keys().copied().filter(|&x| x != node).collect();
        let room = self.memory_room(&self.graph, &others);
        let from = init.state.to_string_lossy().into_owned();
        crate::local_socket::load_window(self, || super::in_room(&host, room, || super::pool::load(&host, &from))).map_err(|f| f.message)?;
        if !choices.is_empty() {
            self.item_choices.insert(node, choices);
        }
        self.observe(node);
        Ok(())
    }

    /// An init Sound as a sound of the engine `source` plays; none where that engine has no room or cannot take it.
    fn join_init(&mut self, name: &str, source: u32, init: &Init) -> Result<Option<u32>, String> {
        validate_tree(&init.state)?;
        self.check_assets(&init.node)?;
        let choices = item_choices_of(&init.node)?;
        let Some(led) = self.lead(source)? else { return Ok(None) };
        let Some(context) = join_engine(&led.engine, &init.state, false, self.open_memory_room())? else { return Ok(None) };
        let node = self.adopt(name, Arc::new(Host::Context(context)))?;
        if !choices.is_empty() {
            self.item_choices.insert(node, choices);
        }
        Ok(Some(node))
    }
}

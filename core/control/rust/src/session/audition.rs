// SPDX-License-Identifier: AGPL-3.0-or-later
//! Audition (RFC 0021) and version comparison (RFC 0043), matching `core/control/src/audition.cpp`.
//!
//! What an audition replaces is kept as the undo history keeps a removed plugin: the `Model`
//! before it (holding `Arc<Host>` instances), so stopping restores the exact same instances
//! with their state rather than reloading copies.
//!
//! Sound audition loads through `load_sound_into`; version comparison moves nodes through
//! `use_version`, with the C++'s validation, budget checks, and rollback on failure.

use super::{undo, ChangeKind, PerformanceInfo, Session};
use crate::transport::ClockSource;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;

/// Currently active audition (`Control::Audition`, `id` empty when none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Audition {
    pub id: String,
    pub kind: String,
    pub part: u32,
}

/// One plugin version pair requested for an A/B audition (`Control::Compared`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compared {
    pub format: String,
    pub id: String,
    pub from: String,
    pub to: String,
}

/// Error from `audition.start` / `audition.switch`, distinguishing `-32602` (`Invalid`) from `-32005` (`Failed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditionError {
    Invalid(String),
    Failed(String),
}

pub(super) struct Auditioning {
    what: Audition,
    before: Arc<undo::Model>,
    other: Option<Arc<undo::Model>>,
    side: Option<char>,
    undo: Vec<undo::Step>,
    redo: Vec<undo::Step>,
    floor: u64,
    saved: u64,
    saved_graph: undo::SavedGraph,
    info: PerformanceInfo,
    root: Option<String>,
    opened: bool,
    tempo: f64,
    clock: ClockSource,
    scene: u32,
    mapping_scene: u32,
}

impl Auditioning {
    /// The builds the set-aside Performance holds, its undo and redo steps' too (installedPlugins' setAside): audition.stop
    /// puts them back, so they are kept.
    pub(super) fn held_paths(&self, into: &mut std::collections::BTreeSet<String>) {
        for (_, hosted) in self.before.nodes.values() {
            if hosted.host.failure().is_empty() {
                into.insert(hosted.host.descriptor(|d| d.path.to_string_lossy().into_owned()));
            }
        }
        for step in self.undo.iter().chain(&self.redo) {
            step.held_paths(into);
        }
    }
}

impl Auditioning {
    /// What it set aside, and the other side of a comparison.
    pub(super) fn models(&self) -> impl Iterator<Item = &Arc<undo::Model>> {
        std::iter::once(&self.before).chain(&self.other)
    }
    pub(super) fn unsaved(&self) -> bool {
        self.undo.last().map_or(self.floor, |s| s.serial) != self.saved
    }
}

impl Session {
    /// A save while something is tried. Where it wrote the files of what is set aside, those hold what is tried, so what
    /// `audition.stop` puts back is not what was saved.
    pub(super) fn saved_in_audition(&mut self) {
        if let Some(a) = self.audition.as_mut().filter(|a| a.what.kind == "sound" || a.info.id == self.performance.info.id) {
            a.saved = u64::MAX;
            a.saved_graph = self.saved_graph.clone(); // what its files hold now
        }
    }

    /// Refuses a save while side `a` of a comparison plays: it would write what was set aside as the item compared.
    pub(crate) fn no_set_aside_playing(&self) -> Result<(), String> {
        if self.audition.as_ref().is_some_and(|a| a.side == Some('a')) {
            return Err("side a of a comparison is playing: switch to side b, or stop the comparison, then save".into());
        }
        Ok(())
    }

    /// `Session::audition`: the item currently being auditioned, or an empty `Audition` if none.
    pub fn audition(&self) -> Audition {
        self.audition.as_ref().map_or_else(Audition::default, |a| a.what.clone())
    }

    /// `Session::auditionStart`: tries a library Performance (or Sound) without keeping it.
    pub fn audition_start(&mut self, id: &str, part: u32, versions: &[Compared]) -> Result<(), AuditionError> {
        if self.audition.is_some() {
            self.audition_stop(false).map_err(AuditionError::Failed)?;
        }
        let found = {
            let lib = self.library().map_err(AuditionError::Failed)?;
            lib.find(id)
                .filter(|item| item.kind == "sound" || item.kind == "performance")
                .cloned()
                .ok_or_else(|| AuditionError::Invalid("no such Performance or Sound in the library".to_owned()))?
        };
        if found.kind == "sound" {
            self.find_part(part).map_err(AuditionError::Invalid)?;
        }
        if !versions.is_empty() && self.budget().cpu > 0.0 {
            let e = self.estimate(&found.path).map_err(AuditionError::Failed)?;
            if !e.seamless {
                let mut pair = String::new();
                for v in versions {
                    if !pair.is_empty() {
                        pair.push_str(", ");
                    }
                    pair.push_str(&format!("{} {} and {}", v.id, v.from, v.to));
                }
                let ceiling = self.memory_ceiling();
                let open_mem = self.estimate("").map_err(AuditionError::Failed)?.memory;
                let both = e.memory.saturating_add(open_mem);
                let detail = if ceiling != 0 && both > ceiling {
                    format!("{} MiB more than is free", (both - ceiling + (1 << 20) - 1) >> 20)
                } else {
                    "more audio time than this device allows".to_owned()
                };
                return Err(AuditionError::Failed(format!("comparing {} with {pair} needs both loaded at once, {detail}", found.name)));
            }
        }
        self.record();
        let snapshot = Auditioning {
            what: Audition { id: found.id.clone(), kind: found.kind.clone(), part: if found.kind == "sound" { part } else { 0 } },
            before: Arc::new(self.model()),
            other: None,
            side: None,
            undo: self.undo.clone(),
            redo: self.redo.clone(),
            floor: self.floor,
            saved: self.saved,
            saved_graph: self.saved_graph.clone(),
            info: self.performance.info.clone(),
            root: self.performance.open_root.clone(),
            opened: self.performance.opened,
            tempo: self.shared.tempo.load(SeqCst),
            clock: self.clock_source(),
            scene: self.scenes.selected,
            mapping_scene: self.scenes.mapping,
        };
        if found.kind == "sound" {
            self.load_sound_into(part, Path::new(&found.path)).map_err(AuditionError::Failed)?;
        } else {
            if self.budget().cpu > 0.0 {
                let e = self.estimate(&found.path).map_err(AuditionError::Failed)?;
                if e.fits && !e.seamless {
                    return Err(AuditionError::Failed(format!(
                        "auditioning {} needs room for it and the open Performance together, more than this device allows",
                        found.name
                    )));
                }
            }
            self.performance.keep_instances = true;
            let loaded = self.load_performance(&found.path, false);
            self.performance.keep_instances = false;
            loaded.map_err(AuditionError::Failed)?;
        }
        self.audition = Some(snapshot);
        if versions.is_empty() {
            return Ok(());
        }
        let result = (|| -> Result<(), AuditionError> {
            let before_nodes: BTreeSet<u32> = self.audition.as_ref().map(|a| a.before.nodes.keys().copied().collect()).unwrap_or_default();
            let tried: Vec<u32> = self.nodes.keys().copied().filter(|node| !before_nodes.contains(node)).collect();
            let mark = self.undo.len();
            for version in versions {
                let mut nodes = Vec::new();
                for &node in &tried {
                    let matches = self.graph.node(node).is_some_and(|hosted| {
                        hosted.host.descriptor(|d| d.id.to_string_lossy() == version.id && d.version.to_string_lossy() == version.from)
                    });
                    if matches {
                        nodes.push(node);
                    }
                }
                if nodes.is_empty() {
                    return Err(AuditionError::Invalid(format!("{} does not play {} {}", found.name, version.id, version.from)));
                }
                let plugin = crate::files::versions::PluginVersion {
                    format: version.format.clone(),
                    id: version.id.clone(),
                    version: version.from.clone(),
                };
                self.use_version(plugin, version.to.clone(), nodes, false).map_err(|e| match e {
                    crate::session::VersionError::Invalid(m) => AuditionError::Invalid(m),
                    crate::session::VersionError::Busy(m) | crate::session::VersionError::Failed(m) => AuditionError::Failed(m),
                })?;
            }
            if self.undo.len() > mark {
                if let Some(last) = self.undo.pop() {
                    self.undo.truncate(mark);
                    if mark > 0 {
                        if let Some(previous) = self.undo.last_mut() {
                            previous.after = last.after.clone();
                            previous.serial = last.serial;
                        }
                    } else {
                        self.floor = last.serial;
                    }
                }
            }
            if let Some(audition) = self.audition.as_mut() {
                audition.other = Some(audition.before.clone());
                audition.side = Some('b');
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.audition_stop(false);
        }
        result
    }

    /// `Session::auditionSwitch`: swaps between side `a` (set aside) and side `b` (tried) during a version comparison.
    pub fn audition_switch(&mut self, side: &str) -> Result<(), AuditionError> {
        let want = match side {
            "a" => 'a',
            "b" => 'b',
            _ => return Err(AuditionError::Invalid("side is a or b".to_owned())),
        };
        let Some(current) = self.audition.as_ref().and_then(|a| a.side) else {
            return Err(AuditionError::Invalid("no versions are being compared: start an audition with versions".to_owned()));
        };
        if current == want {
            return Ok(());
        }
        self.record();
        let to = self
            .audition
            .as_mut()
            .and_then(|a| a.other.take())
            .ok_or_else(|| AuditionError::Invalid("no versions are being compared: start an audition with versions".to_owned()))?;
        let now = Arc::new(self.model());
        if let Some(a) = self.audition.as_mut() {
            a.other = Some(now);
        }
        self.sound_instead(&to).map_err(AuditionError::Failed)?;
        if let Some(a) = self.audition.as_mut() {
            a.side = Some(want);
        }
        self.revision += 1;
        self.publish(ChangeKind::Resync, 0, 0, 0.0, false);
        Ok(())
    }

    /// `Session::auditionStop`: ends the active audition, keeping what was tried (`keep`) or
    /// restoring the set-aside Performance/Sound with its original instances and undo history.
    pub fn audition_stop(&mut self, mut keep: bool) -> Result<(), String> {
        let Some(a) = self.audition.take() else { return Ok(()) };
        if a.side == Some('a') {
            keep = false; // keeping side a, what was set aside, is stopping
        }
        if keep {
            let path = {
                let lib = self.library()?;
                let _ = lib.used(&a.what.id);
                if a.what.kind == "performance" {
                    lib.find(&a.what.id).map(|item| item.path.clone())
                } else {
                    None
                }
            };
            if let Some(path) = path {
                self.remember(Path::new(&path));
            }
            return Ok(());
        }
        self.sound_instead(&a.before)?;
        self.undo = a.undo;
        self.redo = a.redo;
        self.floor = a.floor;
        self.saved = a.saved;
        self.saved_graph = a.saved_graph;
        self.mergeable = false;
        if a.what.kind == "performance" {
            self.performance.info = a.info;
            self.performance.opens += 1;
            // A save of what was tried made its folder the open one: performance.reload and the next start read this again.
            self.performance.open_root = a.root;
            if let Some(root) = self.performance.open_root.clone() {
                self.remember(Path::new(&root));
            }
            self.performance.opened = a.opened;
            self.open_tempo(a.tempo);
            self.set_clock_source(a.clock);
            self.scenes.selected = a.scene;
            self.scenes.mapping = a.mapping_scene;
            self.scenes.transition = None;
            self.scenes.pending = None;
            self.rung_out = self.disabled.clone();
            self.sync_wires()?;
            self.commit()?;
        }
        self.revision += 1;
        self.publish(ChangeKind::Resync, 0, 0, 0.0, false);
        Ok(())
    }

    /// `Session::soundInstead`: retires nodes not in `to` (draining their note connections) and
    /// restores `to` so set-aside instances sound again.
    fn sound_instead(&mut self, to: &undo::Model) -> Result<(), String> {
        let going: BTreeSet<u32> = self.nodes.keys().copied().filter(|n| !to.nodes.contains_key(n)).collect();
        self.retire_chain(&going)?;
        for &n in &going {
            self.forget_node(n);
        }
        let from = self.model();
        self.apply(&from, to)?;
        self.observed.clear();
        self.value_revisions.clear();
        let node_ids: Vec<u32> = self.nodes.keys().copied().collect();
        for n in node_ids {
            if let Some(hosted) = self.graph.node(n) {
                let values: Vec<_> = hosted.host.parameters(|ps| ps.iter().map(|p| ((n, p.id), hosted.host.parameter_value(p.id))).collect());
                self.observed.extend(values);
            }
        }
        Ok(())
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preparing Performances ahead, warmth reporting, and reopening the last Performance
//! (`preparePerformance`, `preparePerformances`, `prepareNext`, `prepareMore`,
//! `performanceWarmth`, and `reopenPerformance` in `core/control/src/performance.cpp`).
//!
//! shortcut: memory accounting uses `estimate()` rather than per-worker RSS. Prepare-ahead reads take warm instances
//! when the load is not fresh, but not playing instances (performance.cpp:1474-1490). The estimate's sharing decision
//! is passed to the read, including the memory-pressure shared fallback.

use super::load::{field, performance_root, stamp, text, Prepared};
use super::super::budget::Sharing;
use super::super::Session;
use super::bad;
use crate::files::data_home;
use crate::json;
use oscairn_clap_host::state;
use std::collections::BTreeSet;
use std::path::Path;

const MAX_LAST_BYTES: u64 = 64 * 1024;

impl Session {
    /// `Session::preparePerformance`: prepares `directory` ahead as the sole prepared entry (clearing
    /// any further neighbor entries). Empty `directory` clears everything and returns `false`.
    /// Returns `true` when held as the committed next entry, `false` when not prepared or held only
    /// as opportunistic data.
    pub fn prepare_performance(&mut self, directory: &str) -> Result<bool, String> {
        self.performance.prepared_more.clear();
        self.prepare_next(directory)
    }

    fn prepare_next(&mut self, directory: &str) -> Result<bool, String> {
        if !directory.is_empty() {
            if let Some(p) = &self.performance.prepared {
                let root = performance_root(directory)?;
                if p.root == root && p.stamp == stamp(&p.root) {
                    return Ok(!self.performance.prepared_opportunistic);
                }
            }
        }
        self.performance.prepared = None;
        self.performance.prepared_opportunistic = false;
        if directory.is_empty() {
            return Ok(false);
        }
        let root = performance_root(directory)?;
        let mut opportunistic = false;
        let mut estimated_memory = 0u64;
        let mut sharing = Sharing { share: Self::shares_parts(), ..Sharing::default() };
        if self.budget().cpu > 0.0 {
            sharing = self.sharing(&root.to_string_lossy(), false)?;
            let e = &sharing.estimate;
            estimated_memory = e.memory;
            if !e.fits {
                return Err(bad(format!("this Performance {}", self.too_much(e))));
            }
            if !e.seamless && !e.fades {
                let b = self.budget();
                let used = if self.memory_classes() {
                    self.reserved_memory(false).saturating_add(b.margin).saturating_add(self.committed_memory())
                } else {
                    0
                };
                if !self.memory_classes() || used.saturating_add(e.memory) > b.device {
                    eprintln!("oscairn: not prepared: beside the open Performance it would not fit; it opens at the cue");
                    return Ok(false);
                }
                opportunistic = true;
            }
            if !self.room_to_prepare(&sharing.estimate) {
                eprintln!("oscairn: not prepared ahead: the system is short of memory for it; it opens at the cue");
                return Ok(false);
            }
        }
        let mut prepared = self.read_taking(&root, false, false, &sharing)?;
        prepared.estimated_memory = estimated_memory;
        self.graph.reserve_ids(&prepared.next);
        self.performance.prepared = Some(Box::new(prepared));
        self.performance.prepared_opportunistic = opportunistic;
        Ok(!opportunistic)
    }

    /// `Session::preparePerformances`: prepares a list of neighbor Performances, nearest first.
    /// The first non-empty entry is the committed next entry (`prepare_next`); the rest are held
    /// as opportunistic data. Returns, for each entry, whether it is held prepared after eviction.
    pub fn prepare_performances(&mut self, directories: &[String]) -> Result<Vec<bool>, String> {
        let mut held = vec![false; directories.len()];
        let Some(first) = directories.iter().position(|d| !d.is_empty()) else {
            self.prepare_performance("")?;
            return Ok(held);
        };
        let mut named = BTreeSet::new();
        for d in directories.iter().skip(first + 1) {
            if let Ok(r) = std::fs::canonicalize(d) {
                named.insert(r);
            }
        }
        self.performance.prepared_more.retain(|p| named.contains(&p.root));
        let first_dir = directories.get(first).map(String::as_str).unwrap_or_default();
        let first_root = performance_root(first_dir)?;
        let already_first = self
            .performance
            .prepared
            .as_ref()
            .is_some_and(|p| p.root == first_root && p.stamp == stamp(&first_root));
        if !already_first {
            self.prepare_next(first_dir)?;
        }
        let first_held = self.performance.prepared.as_ref().is_some_and(|p| p.root == first_root);
        if let Some(slot) = held.get_mut(first) {
            *slot = first_held;
        }
        let mut existing = std::mem::take(&mut self.performance.prepared_more);
        let mut keep: Vec<Prepared> = Vec::new();
        let mut kept_bytes = 0u64;
        let mut fits = true;
        for (i, d) in directories.iter().enumerate().skip(first + 1) {
            if d.is_empty() {
                continue;
            }
            let step = (|| -> Result<bool, String> {
                let root = performance_root(d)?;
                if first_held && root == first_root {
                    return Ok(true);
                }
                if keep.iter().any(|p| p.root == root) {
                    return Ok(true);
                }
                let now = stamp(&root);
                if let Some(pos) = existing.iter().position(|p| p.root == root && p.stamp == now) {
                    let entry = existing.remove(pos);
                    kept_bytes = kept_bytes.saturating_add(entry.estimated_memory);
                    keep.push(entry);
                    return Ok(true);
                }
                if !fits {
                    return Ok(false);
                }
                existing.retain(|p| p.root != root);
                match self.prepare_more(d, kept_bytes)? {
                    Some(entry) => {
                        kept_bytes = kept_bytes.saturating_add(entry.estimated_memory);
                        keep.push(entry);
                        Ok(true)
                    }
                    None => {
                        fits = false;
                        Ok(false)
                    }
                }
            })();
            match step {
                Ok(is_held) => {
                    if let Some(slot) = held.get_mut(i) {
                        *slot = is_held;
                    }
                }
                Err(e) => eprintln!("oscairn: not prepared ahead: {e}"),
            }
        }
        self.performance.prepared_more = keep;
        self.evict_opportunistic();
        for i in first..directories.len() {
            if held.get(i).copied().unwrap_or(false) {
                let d = directories.get(i).cloned().unwrap_or_default();
                let is_warm = self.performance_warmth(&[d]).first().copied().unwrap_or(false);
                if let Some(slot) = held.get_mut(i) {
                    *slot = is_warm;
                }
            }
        }
        Ok(held)
    }

    fn prepare_more(&mut self, directory: &str, held: u64) -> Result<Option<Prepared>, String> {
        let root = performance_root(directory)?;
        let mut estimated_memory = 0u64;
        let mut sharing = Sharing { share: Self::shares_parts(), ..Sharing::default() };
        if self.budget().cpu > 0.0 {
            if !self.memory_classes() {
                return Ok(None);
            }
            sharing = self.sharing(&root.to_string_lossy(), false)?;
            let e = &sharing.estimate;
            estimated_memory = e.memory;
            let b = self.budget();
            let opp_next = self
                .performance
                .prepared
                .as_ref()
                .filter(|_| self.performance.prepared_opportunistic)
                .map_or(0, |p| p.estimated_memory);
            let used = self
                .reserved_memory(false)
                .saturating_add(b.margin)
                .saturating_add(self.committed_memory())
                .saturating_add(opp_next)
                .saturating_add(held);
            if !e.fits || used.saturating_add(e.memory) > b.device {
                eprintln!("oscairn: not prepared ahead: beside the open Performance and the entries held it would not fit; it opens at the cue");
                return Ok(None);
            }
            if !self.room_to_prepare(&sharing.estimate) {
                eprintln!("oscairn: not prepared ahead: the system is short of memory for it; it opens at the cue");
                return Ok(None);
            }
        }
        let mut prepared = self.read_taking(&root, false, false, &sharing)?;
        prepared.estimated_memory = estimated_memory;
        self.graph.reserve_ids(&prepared.next);
        Ok(Some(prepared))
    }

    /// `Session::performanceWarmth`: whether each directory is warm (currently open or held unchanged
    /// in `prepared` / `prepared_more`).
    pub fn performance_warmth(&self, directories: &[String]) -> Vec<bool> {
        // openRoot_ as the C++ keeps it: canonical after a load, the folder as given after a save, compared as it is.
        let open_root = self.performance.open_root.as_deref().and_then(|r| std::fs::canonicalize(r).ok());
        directories
            .iter()
            .map(|d| {
                if d.is_empty() {
                    return false;
                }
                let Ok(root) = std::fs::canonicalize(d) else { return false };
                if self.performance.opened && open_root.as_ref() == Some(&root) {
                    return true;
                }
                let now = stamp(&root);
                if now.is_none() {
                    return false;
                }
                if self.performance.prepared.as_ref().is_some_and(|p| p.root == root && p.stamp == now) {
                    return true;
                }
                self.performance.prepared_more.iter().any(|p| p.root == root && p.stamp == now)
            })
            .collect()
    }

    /// `Session::reopenPerformance`: called once at startup to reopen the last remembered Performance
    /// from `<dataHome>/library/last.json`. Returns an empty string on success or when nothing was
    /// reopened, or a user-facing notice when the remembered Performance failed to open.
    /// Err: no data folder (dataHome throws in the C++, an internal error there), and nothing remembered.
    pub fn reopen_performance(&mut self) -> Result<String, String> {
        let first = self.performance.last.is_none();
        let last_path = data_home()?.join("library").join("last.json");
        self.performance.last = Some(last_path.clone());
        if !first {
            return Ok(String::new());
        }
        if self.performance.opened || !self.undo.is_empty() {
            eprintln!(
                "oscairn: the last Performance is not reopened: this engine has {} already",
                if self.performance.opened { "opened or saved one" } else { "been edited (a control moved counts)" }
            );
            return Ok(String::new());
        }
        let read_last = (|| -> Result<String, String> {
            let bytes = state::read(&last_path, MAX_LAST_BYTES).map_err(|f| f.message)?;
            let doc = json::parse(&bytes).ok_or_else(|| "invalid JSON".to_owned())?;
            let mut folder = text(Some(field(&doc, "performance")?))?.to_owned();
            self.performance.remembered = String::from_utf8_lossy(&bytes).into_owned();
            if let Some(id_val) = doc.member("id") {
                let id = text(Some(id_val))?;
                if let Ok(lib) = self.library() {
                    if let Some(item) = lib.find(id).filter(|i| i.kind == "performance") {
                        folder = item.path.clone();
                    }
                }
            }
            Ok(folder)
        })();
        let Ok(folder) = read_last else {
            return Ok(String::new()); // none remembered, missing, or unreadable/corrupt last.json
        };
        let refused_before = self.performance.refused_loads;
        let opening = folder.clone();
        let attempt = self.while_loading(&opening, |this| -> Result<(), String> {
            let doc_path = Path::new(&folder).join("performance.json");
            if !std::fs::metadata(&doc_path).is_ok_and(|m| m.is_file()) {
                return Err("it is no longer there".to_owned());
            }
            if this.prepare_performance(&folder)? {
                if let Some(p) = &this.performance.prepared {
                    for (&node, name) in &p.names {
                        if let Some(hosted) = p.next.node(node) {
                            let why = hosted.host.failure();
                            if !why.is_empty() {
                                let short = why.split("; its place").next().unwrap_or(&why);
                                return Err(format!("its plugin {name}: {short}"));
                            }
                        }
                    }
                }
            }
            this.load_performance(&folder, false)?;
            this.clear_history();
            Ok(())
        });
        Ok(match attempt {
            Ok(()) => String::new(),
            Err(x) => {
                self.performance.prepared = None;
                self.performance.prepared_opportunistic = false;
                let why = x.strip_prefix("Performance: ").unwrap_or(&x);
                let leaf = Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let notice = format!("The last Performance, {leaf}, did not open, so Untitled is open: {why}");
                self.performance.notices.push(notice.clone());
                eprintln!("oscairn: {notice}");
                if self.performance.refused_loads == refused_before {
                    self.performance.refused_loads += 1;
                }
                self.performance.refusal.clone_from(&notice);
                notice
            }
        })
    }
}

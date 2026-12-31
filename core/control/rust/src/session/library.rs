// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library browsing, indexed folders, and item metadata (`Session::libraryTypes`, `libraries`,
//! `libraryFolders`, `addLibraryFolder`, `removeLibraryFolder`, `libraryRescan`, `libraryQuery`,
//! `libraryFavorite`, `libraryTag`, `libraryEdit`, `libraryCopy`, `deleteLibraryItem`), ported
//! from `core/control/src/performance.cpp`, `budget.cpp` and `session.h`.

use super::performance::{bad, check_info_fields, pick_listed, saved_item_dependencies};
use super::budget::SavedItem;
use super::compat::Played;
use super::{PerformanceInfo, RemovalWarning, Session};
use crate::files::{info, item_types, library};
use crate::files::library::{Library, LibraryItem};
use crate::files::versions::{rename_error, sync_path, sync_tree};
use crate::json::{self, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

/// RFC 0052 slice 8's removal warnings, over the same saved documents and load rule as `pick_item`. A saved document that
/// is itself removed is not named.
pub(crate) fn removal_warnings(lib: &Library, assets: &Path, removed: &[LibraryItem]) -> Vec<RemovalWarning> {
    let mut saved: Vec<LibraryItem> = lib.all_items().iter().filter(|item| matches!(item.kind.as_str(), "performance" | "sound")).cloned().collect();
    for (folder, _) in super::packages_read::asset_roots(assets) {
        for kind in ["performance", "sound"] {
            let document = folder.join(if kind == "performance" { "performance.json" } else { "sound.json" });
            let Ok(bytes) = info::read_bounded(&document, info::MAX_FILE) else { continue };
            let Some(doc) = json::parse(&bytes) else { continue };
            let Some(info_doc) = doc.member("info") else { continue };
            let (Some(Value::String(id)), Some(Value::String(name))) = (info_doc.member("id"), info_doc.member("name")) else { continue };
            if id.len() > 4096 || name.len() > 4096 || id.contains('\0') || name.contains('\0') {
                continue;
            }
            let item = LibraryItem {
                kind: kind.to_owned(),
                path: folder.to_string_lossy().into_owned(),
                id: id.clone(),
                name: name.clone(),
                ..Default::default()
            };
            saved.push(item);
        }
    }
    let removed: HashSet<&Path> = removed.iter().map(|r| Path::new(&r.path)).collect();
    saved.retain(|item| !removed.contains(Path::new(&item.path)));
    saved.sort_by(|a, b| (&a.kind, &a.id, &a.path, &a.name).cmp(&(&b.kind, &b.id, &b.path, &b.name)));
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut listed: BTreeMap<String, Vec<LibraryItem>> = BTreeMap::new(); // each type's items, listed once
    let mut visit = |item: &LibraryItem| {
        let Ok(bytes) = info::read_bounded(&Path::new(&item.path).join(if item.kind == "performance" { "performance.json" } else { "sound.json" }), info::MAX_FILE) else { return };
        let Some(doc) = json::parse(&bytes) else { return };
        let Ok(dependencies) = saved_item_dependencies(&doc) else { return };
        for dependency in dependencies {
            let items = listed.entry(dependency.kind.clone()).or_insert_with(|| asset_items_of(&lib.types, lib.all_items(), &dependency.kind, 0).map_or_else(|_| Vec::new(), |l| l.items));
            let Some((step, pick)) = pick_listed(&dependency, items) else { continue };
            if !matches!(step, 1 | 2) || !removed.contains(Path::new(&pick.path)) {
                continue;
            }
            if seen.insert((item.kind.clone(), item.id.clone(), item.path.clone())) {
                out.push(RemovalWarning {
                    kind: item.kind.clone(),
                    id: item.id.clone(),
                    name: if item.name.is_empty() { "Untitled".into() } else { item.name.clone() },
                });
            }
        }
    };
    for item in &saved {
        visit(item);
    }
    // The closure's borrow ends after the loop; sort the completed warnings.
    out.sort_by(|a, b| (&a.kind, &a.id, &a.name).cmp(&(&b.kind, &b.id, &b.name)));
    out
}

/// Errors returned by library methods that distinguish invalid arguments (`-32602`) from failures (`-32005`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryError {
    Invalid(String),
    Failed(String),
}

/// An item type listed by `library.types` (`Control::LibraryType`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryType {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub plural: String,
    pub storage: String,
    pub owner: String,
    pub read_only: bool,
}

/// One item returned by `library.query`, with its resolved type ID and session-level flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryQueryItem {
    pub item: library::LibraryItem,
    pub type_id: String,
    pub unfit: String,
    pub missing: bool,
}

/// The result of `library.query` (`Control::LibraryResult`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LibraryQueryResult {
    pub items: Vec<LibraryQueryItem>,
    pub tags: Vec<(String, u32)>,
    pub total: u32,
    pub tag_colors: Vec<(String, String)>,
    pub hidden_tags: Vec<String>,
    pub sources: Vec<String>,
    pub type_tags: Vec<String>,
}

/// The result of `assets.items` (RFC 0052).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssetItems {
    pub items: Vec<library::LibraryItem>,
    pub truncated: bool,
}

#[cfg(test)]
thread_local! {
    /// The item lists made on this thread, for the test that a removal makes one per type.
    static LISTINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `assets.items` and oscairn.assets draft 5's list over a library's types and items (RFC 0052): the items of `type_id` at
/// most `max_version` (0: any) whose fields fit oscairn_item_t, in its order, at most OSCAIRN_ITEMS_MAX.
pub(crate) fn asset_items_of(types: &[item_types::ItemType], all: &[library::LibraryItem], type_id: &str, max_version: u32) -> Result<AssetItems, String> {
    #[cfg(test)]
    LISTINGS.with(|n| n.set(n.get() + 1));
    let t = item_types::item_type(types, type_id).filter(|t| t.id == type_id).ok_or_else(|| "unknown item type".to_owned())?;
    if !t.indexed() {
        return Ok(AssetItems::default());
    }
    const MAX_ITEMS: usize = 1024; // RFC 0052's OSCAIRN_ITEMS_MAX
    let mut items: Vec<library::LibraryItem> = all
        .iter()
        .filter(|item| {
            item.kind == t.kind()
                && (max_version == 0 || item.version <= max_version)
                && !item.id.is_empty()
                && item.id.len() <= 64
                && item.name.len() <= 256
                && !item.name.bytes().any(|c| c < 32 || c == 127)
                && item.hash.len() == 64
                && item.hash.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                && item.library.len() <= 64
                && !item.path.is_empty()
        })
        .filter_map(|item| {
            let mut item = item.clone();
            item.path = Path::new(&item.path).join(&t.document).to_string_lossy().into_owned();
            (item.path.len() < 1024).then_some(item) // oscairn_item_t's path holds 1023 bytes and its NUL
        })
        .collect();
    items.sort_by(|a, b| (&a.name, &a.id, &a.hash, &a.library, &a.path).cmp(&(&b.name, &b.id, &b.hash, &b.library, &b.path)));
    let truncated = items.len() > MAX_ITEMS;
    items.truncate(MAX_ITEMS);
    Ok(AssetItems { items, truncated })
}

fn type_of<'a>(types: &'a [item_types::ItemType], kind: &str) -> Result<&'a item_types::ItemType, String> {
    item_types::item_type(types, kind).filter(|t| t.indexed()).ok_or_else(|| bad(format!("no item type {kind} in the library")))
}

/// Recursively copies `from` into `to` (which must not yet exist), rejecting symbolic links.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let entries = std::fs::read_dir(from).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if kind.is_symlink() {
            return Err(format!("cannot copy symbolic link {}", src.display()));
        } else if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else if kind.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The plugins a saved Performance or Sound names that `installed` (format, ID, version) says are not here (`Session::missingPlugins`).
fn missing_plugins(doc: &Value, installed: &mut dyn FnMut(&str, &str, &str) -> bool) -> BTreeSet<(String, String, String)> {
    let mut missing = BTreeSet::new();
    let Some(Value::Array(nodes)) = doc.member("nodes") else { return missing };
    if nodes.len() > 256 {
        return missing;
    }
    for node in nodes {
        let Some(plugin) = node.member("plugin") else { continue };
        let (Some(Value::String(format)), Some(Value::String(id)), Some(Value::String(version))) =
            (plugin.member("format"), plugin.member("id"), plugin.member("version"))
        else {
            return missing;
        };
        if !id.is_empty() && !installed(format, id, version) {
            missing.insert((format.clone(), id.clone(), version.clone()));
        }
    }
    missing
}

impl Session {
    /// Returns `(id, kind)` if `id_or_kind` names an indexed item type known to the library.
    pub(crate) fn indexed_item_type(&mut self, id_or_kind: &str) -> Result<Option<(String, String)>, String> {
        let lib = self.library()?;
        Ok(item_types::item_type(&lib.types, id_or_kind).filter(|t| t.indexed()).map(|t| (t.id.clone(), t.kind().to_owned())))
    }

    /// `Session::libraryTypes`.
    pub fn library_types(&mut self) -> Result<Vec<LibraryType>, String> {
        let lib = self.library()?;
        Ok(lib
            .types
            .iter()
            .map(|t| LibraryType {
                id: t.id.clone(),
                kind: t.kind().to_owned(),
                name: t.name.clone(),
                plural: t.plural.clone(),
                storage: t.storage.clone(),
                owner: t.owner.clone(),
                read_only: !t.owner.is_empty() && !lib.installed_owns(t),
            })
            .collect())
    }

    /// `Session::libraries`.
    pub fn libraries(&mut self) -> Result<Vec<library::InstalledLibrary>, String> {
        Ok(self.library()?.installed())
    }

    /// `Session::libraryFolders`.
    pub fn library_folders(&mut self) -> Result<Vec<String>, String> {
        Ok(self.library()?.folders().to_vec())
    }

    /// `Session::addLibraryFolder`.
    pub fn add_library_folder(&mut self, folder: &str) -> Result<(), LibraryError> {
        let lib = self.library().map_err(LibraryError::Failed)?;
        lib.add_folder(folder).map_err(|e| if e.starts_with("not a folder: ") { LibraryError::Invalid(e) } else { LibraryError::Failed(e) })
    }

    /// `Session::removeLibraryFolder`.
    pub fn remove_library_folder(&mut self, folder: &str) -> Result<(), LibraryError> {
        let lib = self.library().map_err(LibraryError::Failed)?;
        lib.remove_folder(folder).map_err(|e| {
            if e.starts_with("not a folder the library indexes: ") {
                LibraryError::Invalid(e)
            } else {
                LibraryError::Failed(e)
            }
        })
    }

    /// `Session::libraryRescan`.
    pub fn library_rescan(&mut self) -> Result<u32, String> {
        Ok(self.library()?.rescan())
    }

    /// `Session::assetItems` (`assets.items`, RFC 0052).
    pub fn asset_items(&mut self, type_id: &str, max_version: u32) -> Result<AssetItems, String> {
        let lib = self.library()?;
        lib.collect();
        asset_items_of(&lib.types, lib.all_items(), type_id, max_version)
    }

    /// Why the item in `folder` does not fit this device's budget; empty when it does, no budget is set, or it cannot be read
    /// (opening it says why).
    pub(super) fn unfit(&mut self, folder: &str) -> String {
        SavedItem::read(folder).map_or_else(|_| String::new(), |saved| self.unfit_item(&saved, &mut Played::new()))
    }

    /// What the list reads of an item's files, kept while its content hash (every file in its folder, at the last rescan) is
    /// the same; none when they are not a Performance's or a Sound's.
    fn saved_item(&mut self, item: &LibraryItem) -> Option<Arc<SavedItem>> {
        if let Some((_, saved)) = self.saved_items.get(&item.path).filter(|(hash, _)| *hash == item.hash) {
            return Some(saved.clone());
        }
        let saved = Arc::new(SavedItem::read(&item.path).ok()?);
        if !item.hash.is_empty() {
            self.saved_items.insert(item.path.clone(), (item.hash.clone(), saved.clone()));
        }
        Some(saved)
    }

    /// `Session::libraryQuery`.
    pub fn library_query(&mut self, query: &library::LibraryQuery) -> Result<LibraryQueryResult, String> {
        let lib = self.library()?;
        lib.collect();
        let result = lib.query(query);
        let types: Vec<String> =
            result.items.iter().map(|i| item_types::item_type(&lib.types, &i.kind).map_or_else(|| i.kind.clone(), |t| t.id.clone())).collect();
        let mut builds: BTreeMap<(String, String, String), bool> = BTreeMap::new(); // each plugin looked for once a query
        let mut bundled_versions: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
        let (chosen, mut played) = (Session::chosen_versions(), Played::new()); // and what plays in place of one not here (#893)
        let mut items = Vec::with_capacity(result.items.len());
        for (item, type_id) in result.items.into_iter().zip(types) {
            let (mut missing, mut unfit) = (false, String::new());
            if let Some(saved) = self.saved_item(&item) {
                let bundled = &self.hosts.bundled_plugins;
                let absent = missing_plugins(&saved.doc, &mut |format, id, version| {
                    *builds.entry((format.to_owned(), id.to_owned(), version.to_owned())).or_insert_with(|| {
                        if Session::stored_plugin(format, id, version).is_some() {
                            return true;
                        }
                        let bundled_ver = bundled_versions
                            .entry((format.to_owned(), id.to_owned()))
                            .or_insert_with(|| super::hosts::bundled_plugin_descriptor_in(bundled, format, id).map(|(_, v, _)| v).filter(|v| !v.is_empty()));
                        bundled_ver.as_deref() == Some(version)
                    })
                });
                missing = !absent.is_empty() && !self.plays_whole(&item.path, &absent, &chosen, &bundled_versions, &mut played);
                // What does not fit this device is shown before it is opened (RFC 0025 step 5).
                unfit = self.unfit_item(&saved, &mut played);
            }
            items.push(LibraryQueryItem { item, type_id, unfit, missing });
        }
        if let Some(all) = self.library.as_ref().map(crate::files::library::Library::all_items).filter(|all| self.saved_items.len() > all.len()) {
            let paths: BTreeSet<&str> = all.iter().map(|i| i.path.as_str()).collect();
            self.saved_items.retain(|path, _| paths.contains(path.as_str())); // items gone
        }
        Ok(LibraryQueryResult { items, tags: result.tags, total: result.total, tag_colors: result.tag_colors, hidden_tags: result.hidden_tags, sources: result.sources, type_tags: result.type_tags })
    }

    /// `Session::libraryFavorite`.
    pub fn library_favorite(&mut self, id: &str, favorite: bool) -> Result<(), String> {
        self.library()?.set_favorite(id, favorite)
    }

    /// `Session::libraryTag`.
    pub fn library_tag(&mut self, tag: &str, hidden: bool, color: &str) -> Result<(), LibraryError> {
        let lib = self.library().map_err(LibraryError::Failed)?;
        lib.set_tag(tag, hidden, color).map_err(|e| {
            if e == "invalid tag" || e == "a tag's color is #rrggbb, or empty for none" {
                LibraryError::Invalid(e)
            } else {
                LibraryError::Failed(e)
            }
        })
    }

    /// `Session::libraryEdit`.
    pub fn library_edit(&mut self, id: &str, edit: &PerformanceInfo) -> Result<(), String> {
        let updated = {
            let lib = self.library()?;
            let item = lib.find(id).ok_or_else(|| bad("no such library item"))?;
            if !item.library.is_empty() {
                return Err(bad("a locked library's items cannot be edited; copy it into your own first"));
            }
            if item.read_only {
                return Err(bad("it is read-only: the package of its type is not installed, or it is indexed in place"));
            }
            let t = type_of(&lib.types, &item.kind)?;
            let doc = Path::new(&item.path).join(&t.document);
            let mut cur = info::read_info_file(&doc, &t.format, &lib.types)?;
            check_info_fields(&edit.name, &edit.description, &edit.tags, &edit.color)?;
            cur.name.clone_from(&edit.name);
            cur.description.clone_from(&edit.description);
            cur.tags.clone_from(&edit.tags);
            cur.color.clone_from(&edit.color);
            info::write_info(&doc, &cur)?;
            lib.rescan();
            (cur.name, cur.description, cur.tags, cur.color)
        };
        if self.performance.info.id == id {
            let (name, description, tags, color) = updated;
            self.performance.info.name = name;
            self.performance.info.description = description;
            self.performance.info.tags = tags;
            self.performance.info.color = color;
        }
        Ok(())
    }

    /// `Session::libraryCopy`.
    pub fn library_copy(&mut self, id: &str) -> Result<String, String> {
        let lib = self.library()?;
        let from = lib.find(id).ok_or_else(|| bad("no such library item"))?.clone();
        if from.read_only {
            return Err(bad("it is read-only: the package of its type is not installed, or it is indexed in place"));
        }
        let locked = !from.library.is_empty();
        let name = if locked { from.name.clone() } else { format!("{} copy", if from.name.is_empty() { "Untitled" } else { &from.name }) };
        let to = lib.new_folder(&name, &from.kind)?;
        // Made under a name the library does not read, and on the drive before it takes its own.
        let fresh = to.with_file_name(format!(".{}.new", to.file_name().unwrap_or_default().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&fresh); // one a crash left
        let copied = (|| -> Result<String, String> {
            copy_tree(Path::new(&from.path), &fresh)?;
            let t = type_of(&lib.types, &from.kind)?;
            let doc = fresh.join(&t.document);
            let mut cur = info::read_info_file(&doc, &t.format, &lib.types)?;
            cur.id = library::random_id();
            cur.name = name;
            cur.parent.clear();
            cur.revision = library::random_id();
            cur.hash = info::content_hash_file(&doc)?;
            if locked {
                cur.origin = info::Origin { library: from.library, item: from.id, hash: info::managed_content_hash_file(&doc)? };
            }
            info::write_info(&doc, &cur)?;
            sync_tree(&fresh);
            std::fs::rename(&fresh, &to).map_err(|e| rename_error(&fresh, &to, &e))?;
            sync_path(to.parent().unwrap_or(Path::new("")));
            lib.rescan();
            Ok(cur.id)
        })();
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(&fresh);
        }
        copied
    }

    /// `Session::deleteLibraryItem`.
    pub fn delete_library_item(&mut self, id: &str) -> Result<Vec<RemovalWarning>, String> {
        let lib = self.library()?;
        let item = lib.find(id).ok_or_else(|| bad("no such library item"))?.clone();
        if item.in_place {
            return Err(bad("an item indexed in place is a file of your own: the library never removes it; take its folder out of the library instead"));
        }
        let warnings = removal_warnings(lib, &crate::files::data_home()?.join("assets"), std::slice::from_ref(&item));
        let path = std::path::Path::new(&item.path);
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            // One a crash left set aside first, or the next scan puts it back.
            let _ = std::fs::remove_dir_all(folder.join(format!(".{}.old", name.to_string_lossy())));
        }
        std::fs::remove_dir_all(path).map_err(|e| e.to_string())?;
        lib.rescan();
        lib.forget_orphans();
        Ok(warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::super::budget::Budget;
    use crate::files::versions::flushed;
    use super::super::hosts::{BINARIES_LOADED, BUNDLED_READS};
    use super::*;
    use std::path::PathBuf;

    /// A data folder of this thread's own with `count` Performances of two nodes each, all naming `plugin` 9.0 (not in the store).
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str, count: usize, plugin: &str) -> Result<Folder, String> {
            let root = std::env::temp_dir().join(format!("oscairn-list-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            crate::files::TEST_DATA_HOME.set(Some(root.clone()));
            let folder = Folder(root);
            for n in 0..count {
                folder.save(n, plugin)?;
            }
            Ok(folder)
        }
        fn save(&self, n: usize, plugin: &str) -> Result<(), String> {
            let node = |key: &str| format!(r#"{{"key":"{key}","engine":"{key}","name":"{key}","sound":null,"outputs":[],"plugin":{{"format":"clap","id":"{plugin}","version":"9.0","pathHint":""}}}}"#);
            let doc = format!(
                r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"p{n}","name":"P{n}","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"h","origin":null}},"dependencies":{{"items":[]}},"nodes":[{},{}]}}"#,
                node("a"),
                node("b")
            );
            std::fs::create_dir_all(self.item(n)).and_then(|()| std::fs::write(self.item(n).join("performance.json"), doc)).map_err(|e| e.to_string())
        }
        fn item(&self, n: usize) -> PathBuf {
            self.0.join(format!("Performances/P{n}.oscairn"))
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            crate::files::TEST_DATA_HOME.set(None);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn list(s: &mut Session) -> Result<Vec<(bool, String)>, String> {
        let q = library::LibraryQuery { kind: "performance".into(), ..Default::default() };
        Ok(s.library_query(&q)?.items.into_iter().map(|i| (i.missing, i.unfit)).collect())
    }

    // #895: opening the list read every document again, and the bundled plugins again for each node not in the store.
    #[test]
    fn a_list_looks_for_each_plugin_once_and_reads_an_item_again_only_when_it_changed() -> Result<(), String> {
        let folder = Folder::new("once", 3, "org.example.absent")?;
        let mut s = Session::new(48000.0, 256)?;
        s.set_budget(Budget { cpu: 0.75, memory: 1 << 20, ..Budget::default() })?; // two unmeasured plugins are over the memory
        let before = BUNDLED_READS.with(std::cell::Cell::get);
        let first = list(&mut s)?;
        assert_eq!(BUNDLED_READS.with(std::cell::Cell::get) - before, 1, "six nodes of one plugin: looked for once");
        assert_eq!(first.len(), 3);
        for (n, (missing, unfit)) in first.iter().enumerate() {
            let estimate = s.estimate(&folder.item(n).to_string_lossy())?;
            assert!(*missing && !estimate.fits);
            assert_eq!(*unfit, s.too_much(&estimate), "the reason opening it gives");
        }
        // Gone behind the library's back: a second list still knows it, so it read no document.
        std::fs::remove_file(folder.item(1).join("performance.json")).map_err(|e| e.to_string())?;
        assert_eq!(list(&mut s)?, first);
        assert_eq!(s.saved_items.len(), 3);
        s.library_rescan()?;
        assert_eq!(list(&mut s)?.len(), 2);
        assert_eq!(s.saved_items.len(), 2, "what was read of an item gone is let go");
        // Saved again with no plugin named: read again.
        folder.save(0, "")?;
        s.library_rescan()?;
        assert_eq!(list(&mut s)?.iter().map(|i| i.0).collect::<Vec<_>>(), [false, true]);
        Ok(())
    }

    #[test]
    fn a_bundled_plugin_is_loaded_for_its_ids_once_until_it_is_written_again() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let folder = Folder::new("ids", 0, "")?;
        let plugins = folder.0.join("plugins");
        copy_tree_or_file(Path::new(&synth), &plugins.join("synth.clap"))?;
        let loads = || {
            let before = BINARIES_LOADED.with(std::cell::Cell::get);
            assert!(super::super::hosts::bundled_plugin_in(std::slice::from_ref(&plugins), "clap", "org.example.absent").is_none());
            BINARIES_LOADED.with(std::cell::Cell::get) - before
        };
        assert_eq!((loads(), loads()), (1, 0));
        copy_tree_or_file(Path::new(&synth), &plugins.join("other.clap"))?;
        assert_eq!((loads(), loads()), (1, 0), "a new one alone");
        Ok(())
    }

    fn copy_tree_or_file(from: &Path, to: &Path) -> Result<(), String> {
        if from.is_dir() {
            return copy_tree(from, to);
        }
        std::fs::create_dir_all(to.parent().unwrap_or(to)).and_then(|()| std::fs::copy(from, to)).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Everything in a copy is flushed under a name the library does not read, before the copy takes its own (#888).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_library_copy_is_on_the_drive_before_it_takes_its_name() {
        let folder = Folder::new("copy-flush", 0, "").unwrap();
        std::fs::create_dir_all(&folder.0).unwrap();
        let mut s = Session::new(48_000.0, 64).unwrap();
        let id = s.save_performance_to_library("Song", true).unwrap();
        let copy = s.library_copy(&id).unwrap();
        let to = std::path::PathBuf::from(&s.library().unwrap().find(&copy).unwrap().path);
        let (parent, name) = (to.parent().unwrap(), to.file_name().unwrap().to_string_lossy().into_owned());
        let fresh = parent.join(format!(".{name}.new"));
        let flushed = flushed(&folder.0);
        assert!(flushed.contains(&fresh.join("performance.json")) && flushed.contains(&fresh), "{flushed:?}");
        assert_eq!(flushed.last().map(std::path::PathBuf::as_path), Some(parent), "then its name");
        assert!(!fresh.exists() && to.join("performance.json").is_file());
    }

    // #792: a type's items are listed once per removal, however many references the saved documents hold.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_removal_lists_each_type_once() {
        let home = std::env::temp_dir().join(format!("oscairn-removal-cost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let write = |path: &str, text: &str| {
            let file = home.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write(
            "Types/org.example/org.example.model.json",
            r#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
        );
        write(
            "Items/org.example.model/One.omodel/model.json",
            r#"{"format":"org.example.model","version":1,"info":{"id":"model-one","name":"One","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null}}"#,
        );
        let hash = Library::new(&home, item_types::built_in(), "").unwrap().all_items().iter().find(|i| i.id == "model-one").unwrap().hash.clone();
        // Two Performances, each naming 50 models that are not here and then the one that is.
        let mut models: Vec<(String, String)> = (0..50).map(|i| (format!("gone-{i:02}"), format!("{i:064x}"))).collect();
        models.push(("model-one".into(), hash));
        let each = |f: fn(&(String, String)) -> String| models.iter().map(f).collect::<Vec<_>>().join(",");
        let items = each(|(id, sha)| format!(r#"{{"type":"org.example.model","id":"{id}","sha256":"{sha}"}}"#));
        let assets = each(|(id, sha)| format!(r#"{{"library":"","path":"org.example.model:{id}","sha256":"{sha}","optional":true}}"#));
        for name in ["A", "B"] {
            write(
                &format!("Performances/{name}.oscairn/performance.json"),
                &format!(
                    r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"id-{name}","name":"{name}","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"","origin":null}},"dependencies":{{"items":[{items}]}},"nodes":[{{"assets":[{assets}]}}]}}"#
                ),
            );
        }
        let lib = Library::new(&home, item_types::built_in(), "").unwrap();
        let removed = [lib.all_items().iter().find(|i| i.id == "model-one").unwrap().clone()];
        LISTINGS.with(|n| n.set(0));
        let warnings = removal_warnings(&lib, &home.join("assets"), &removed);
        let listings = LISTINGS.with(|n| n.get());
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(warnings.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(listings, 1);
    }

    /// A plugin that lists items before the session opens its library leaves one opened then; a save drops it, so the session
    /// finds what it saved (#957).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_save_drops_the_library_a_plugins_list_opened() {
        let folder = Folder::new("listed-save", 0, "").unwrap();
        std::fs::create_dir_all(&folder.0).unwrap();
        let mut s = Session::new(48_000.0, 64).unwrap();
        assert!(s.item_listing.listed().is_some(), "the list opens the library");
        let id = s.save_performance_to_library("Check", false).unwrap();
        assert!(s.library().unwrap().find(&id).is_some(), "the saved Performance is in the session's library");
        s.load_performance_from_library(&id, false).unwrap();
    }
}

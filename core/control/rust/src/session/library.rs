// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library browsing, indexed folders, and item metadata (`Session::libraryTypes`, `libraries`,
//! `libraryFolders`, `addLibraryFolder`, `removeLibraryFolder`, `libraryRescan`, `libraryQuery`,
//! `libraryFavorite`, `libraryTag`, `libraryEdit`, `libraryCopy`, `deleteLibraryItem`), ported
//! from `core/control/src/performance.cpp`, `budget.cpp` and `session.h`.

use super::performance::{bad, check_info_fields, pick_item, saved_item_dependencies};
use super::{PerformanceInfo, RemovalWarning, Session};
use crate::files::{info, item_types, library};
use crate::files::library::{Library, LibraryItem};
use crate::json::{self, Value};
use std::collections::BTreeSet;
use std::path::Path;

/// RFC 0052 slice 8's removal warnings, over the same saved documents and load rule as `pick_item`.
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
    saved.sort_by(|a, b| (&a.kind, &a.id, &a.path, &a.name).cmp(&(&b.kind, &b.id, &b.path, &b.name)));
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut visit = |item: &LibraryItem| {
        let Ok(bytes) = info::read_bounded(&Path::new(&item.path).join(if item.kind == "performance" { "performance.json" } else { "sound.json" }), info::MAX_FILE) else { return };
        let Some(doc) = json::parse(&bytes) else { return };
        let Ok(dependencies) = saved_item_dependencies(&doc) else { return };
        for dependency in dependencies {
            let Some((step, pick)) = pick_item(&dependency, &lib.types, lib.all_items()) else { continue };
            if !matches!(step, 1 | 2) || !removed.iter().any(|r| Path::new(&r.path) == Path::new(&pick.path)) {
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
}

/// The result of `assets.items` (RFC 0052).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssetItems {
    pub items: Vec<library::LibraryItem>,
    pub truncated: bool,
}

/// `assets.items` and oscairn.assets draft 5's list over a library's types and items (RFC 0052): the items of `type_id` at
/// most `max_version` (0: any) whose fields fit oscairn_item_t, in its order, at most OSCAIRN_ITEMS_MAX.
pub(crate) fn asset_items_of(types: &[item_types::ItemType], all: &[library::LibraryItem], type_id: &str, max_version: u32) -> Result<AssetItems, String> {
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

/// The plugins a saved Performance or Sound folder names that have no build in the store or bundled folders (`Session::missingPlugins`).
fn missing_plugins(directory: &str, bundled: &[std::path::PathBuf]) -> BTreeSet<(String, String, String)> {
    let mut missing = BTreeSet::new();
    let dir = Path::new(directory);
    let sound = dir.join("sound.json");
    let file = if sound.exists() { sound } else { dir.join("performance.json") };
    let Ok(bytes) = info::read_bounded(&file, info::MAX_FILE) else { return missing };
    let Some(doc) = json::parse(&bytes) else { return missing };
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
        if id.is_empty() {
            continue;
        }
        if Session::stored_plugin(format, id, version).is_none() && super::hosts::bundled_plugin_in(bundled, format, id).is_none() {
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
        if self.budget().cpu <= 0.0 {
            return String::new();
        }
        self.estimate(folder).ok().filter(|e| !e.fits).map_or_else(String::new, |e| self.too_much(&e))
    }

    /// `Session::libraryQuery`.
    pub fn library_query(&mut self, query: &library::LibraryQuery) -> Result<LibraryQueryResult, String> {
        let lib = self.library()?;
        lib.collect();
        let result = lib.query(query);
        let types: Vec<String> =
            result.items.iter().map(|i| item_types::item_type(&lib.types, &i.kind).map_or_else(|| i.kind.clone(), |t| t.id.clone())).collect();
        let (bundled, chosen) = (&self.hosts.bundled_plugins, Session::chosen_versions());
        let mut items = result
            .items
            .into_iter()
            .zip(types)
            .map(|(item, type_id)| {
                let absent = missing_plugins(&item.path, bundled);
                let missing = !absent.is_empty() && !self.plays_whole(&item.path, &absent, &chosen);
                LibraryQueryItem { item, type_id, unfit: String::new(), missing }
            })
            .collect::<Vec<_>>();
        // What does not fit this device is shown before it is opened (RFC 0025 step 5).
        // shortcut: each item's document is read on every query; keep the result in the library's index if libraries of thousands make it slow.
        for i in &mut items {
            i.unfit = self.unfit(&i.item.path);
        }
        Ok(LibraryQueryResult { items, tags: result.tags, total: result.total, tag_colors: result.tag_colors, hidden_tags: result.hidden_tags })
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
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if let Err(e) = copy_tree(Path::new(&from.path), &to) {
            let _ = std::fs::remove_dir_all(&to);
            return Err(e);
        }
        let rewrite = (|| -> Result<String, String> {
            let t = type_of(&lib.types, &from.kind)?;
            let doc = to.join(&t.document);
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
            lib.rescan();
            Ok(cur.id)
        })();
        if rewrite.is_err() {
            let _ = std::fs::remove_dir_all(&to);
        }
        rewrite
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

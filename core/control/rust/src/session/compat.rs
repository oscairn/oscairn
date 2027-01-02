// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sounds whose plugin version is not here (#893, RFC 0043): what plays in its place, the user's choices for a read-only
//! library's sounds, `plugins.compatibilityReport` and `plugins.upgradeItems`.
//!
//! A version not here is played by the newest installed one whose publisher says it opens the old state and sounds the
//! same, or that is of the same major version and not older (#988). One its publisher says may sound different is never
//! put in on its own: the user moves the item, or chooses it for a library.

use super::packages_read::{store_folder, stored_identity};
use super::performance::bad;
use super::plugins::PluginKey;
use super::{KeptBy, Session, VersionError, VersionScope};
use crate::files::info::read_bounded;
use crate::files::library::LibraryItem;
use crate::files::repository::older;
use crate::files::versions::{self as fv, claim_with, PluginVersion, VersionClaim};
use crate::files::{data_home, write_atomically};
use crate::json::{self, quote, Value};
use oscairn_package::rules::dotted_version;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_OVERRIDES: usize = 4096;
const MAX_OVERRIDES_FILE: u64 = 1024 * 1024;

/// The user's choice that a read-only library's sounds saved with `plugin` play at version `to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Override {
    library: String,
    plugin: PluginKey,
    to: String,
}

/// What `version_played` said, by library, plugin and where it was saved from: each asked once for a whole list.
pub(super) type Played = BTreeMap<(String, PluginKey, String), Option<String>>;

/// An item of the library that names a plugin version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompatItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub library: String,
    pub read_only: bool,
    pub open: bool,
}

/// An installed library whose items name a plugin version, and the version the user chose for them (empty: none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompatLibrary {
    pub id: String,
    pub name: String,
    pub items: u32,
    pub using: String,
}

/// One plugin version sounds were saved with (`plugins.compatibilityReport`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompatPlugin {
    pub plugin: PluginVersion,
    pub name: String,
    /// "upgradeable" and "missing": not here, with and without a newer version here that opens its state. "outdated": here,
    /// with one.
    pub status: &'static str,
    /// The newest installed version that says it opens this one's state, and what it says.
    pub to: Option<(String, VersionClaim)>,
    /// The version that plays these sounds on its own, as it sounds the same; empty for none.
    pub automatic: String,
    pub items: Vec<CompatItem>,
    pub libraries: Vec<CompatLibrary>,
    /// The open Performance's nodes silent for want of it, when only those were asked for.
    pub nodes: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompatReport {
    pub plugins: Vec<CompatPlugin>,
    /// Items whose document could not be read, by name.
    pub unreadable: Vec<String>,
}

/// What `plugins.upgradeItems` is asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Upgrade {
    pub plugin: PluginVersion,
    pub to: String,
    pub dry_run: bool,
    /// Every item of the user's own that names the version, `items` then empty.
    pub all_user: bool,
    pub items: Vec<String>,
    /// Read-only libraries whose sounds play at `to` from now on.
    pub libraries: Vec<String>,
    /// Libraries whose sounds go back to the version they name.
    pub revert: Vec<String>,
    /// Remove the old version when nothing uses it any more.
    pub prune: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradeStarted {
    /// The version job (`versions.job`), none when there are no items to move.
    pub job: Option<u64>,
    pub items: u32,
    pub pruned: Option<Pruned>,
}

/// What became of a version `plugins.upgradeItems` was asked to remove.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    pub removed: bool,
    pub kept_by: Vec<KeptBy>,
}

fn key_of(plugin: &PluginVersion) -> PluginKey {
    (plugin.format.clone(), plugin.id.clone(), plugin.version.clone())
}

/// An item only its publisher or its own folder changes: a move skips it (`check_item`).
fn locked(item: &LibraryItem) -> bool {
    !item.library.is_empty() || item.read_only || item.in_place
}

fn overrides_file() -> Result<PathBuf, String> {
    Ok(data_home()?.join("compatibility.json"))
}

/// The user's choices, none when the file is absent; an entry that is not one is passed over.
fn overrides() -> Vec<Override> {
    let Some(doc) = overrides_file().and_then(|f| read_bounded(&f, MAX_OVERRIDES_FILE)).ok().and_then(|b| fv::parse(&b).ok()) else {
        return Vec::new();
    };
    let of = |v: &Value, k: &str| fv::text(v.member(k));
    fv::elements(doc.member("overrides"))
        .iter()
        .take(MAX_OVERRIDES)
        .map(|v| Override { library: of(v, "library"), plugin: (of(v, "format"), of(v, "id"), of(v, "from")), to: of(v, "to") })
        .filter(|o| ![&o.library, &o.plugin.0, &o.plugin.1, &o.plugin.2, &o.to].iter().any(|s| s.is_empty()))
        .collect()
}

fn write_overrides(list: &[Override]) -> Result<(), String> {
    if list.len() > MAX_OVERRIDES {
        return Err(bad(format!("at most {MAX_OVERRIDES} library choices")));
    }
    let entries: Vec<String> = list
        .iter()
        .map(|o| {
            let (format, id, from) = &o.plugin;
            format!(r#"{{"library":{},"format":{},"id":{},"from":{},"to":{}}}"#, quote(&o.library), quote(format), quote(id), quote(from), quote(&o.to))
        })
        .collect();
    write_atomically(&overrides_file()?, &format!("{{\"overrides\":[{}]}}\n", entries.join(",")))
}

/// The installed library the folder `at` is in, by ID; empty for one of the user's own.
fn library_of(at: &Path) -> String {
    let inside = || {
        let libraries = std::fs::canonicalize(data_home().ok()?.join("Libraries")).ok()?;
        let at = std::fs::canonicalize(at).ok()?;
        let first = at.strip_prefix(libraries).ok()?.components().next()?;
        Some(first.as_os_str().to_string_lossy().into_owned())
    };
    inside().unwrap_or_default()
}

/// The installed versions of `plugin` newer than it with a build for this platform, newest first.
fn newer_installed(plugin: &PluginVersion) -> Vec<String> {
    let Some(store) = data_home().ok().map(|h| h.join("Plugins").join(&plugin.format)) else { return Vec::new() };
    let prefix = oscairn_package::rules::plugin_folder_name(&plugin.id, "");
    let mut newer: Vec<String> = std::fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| (e.path(), stored_identity(&e.path())))
        .filter(|(at, p)| p.id == plugin.id && p.format == plugin.format && store_folder(&p.format, &p.id, &p.version).is_ok_and(|f| f == *at) && Session::stored_plugin(&p.format, &p.id, &p.version).is_some())
        .map(|(_, p)| p.version)
        .filter(|v| older(&plugin.version, v))
        .collect();
    newer.sort_by(|a, b| if older(a, b) { std::cmp::Ordering::Greater } else if older(b, a) { std::cmp::Ordering::Less } else { b.cmp(a) });
    newer
}

/// Whether the installed version `to` plays sounds saved with `plugin` without being asked (#988, #996): both dotted
/// numbers, `to` not older and of the same major version, and its publisher does not exclude `plugin.version` via
/// `opensStateFrom`. When `require_unchanged` is true, also requires `soundChanges` to be empty so a sound-unchanged
/// release is preferred over one with a cumulative `soundChanges` note when both are installed.
fn same_line(plugin: &PluginVersion, to: &str, require_unchanged: bool) -> bool {
    if !in_line(&plugin.version, to) {
        return false;
    }
    let declared = store_folder(&plugin.format, &plugin.id, to).and_then(|f| read_bounded(&f.join("plugin.json"), 64 * 1024)).ok().and_then(|b| fv::parse(&b).ok());
    let Some(doc) = declared else { return false };
    let floor = fv::text(doc.member("opensStateFrom"));
    (floor.is_empty() || !older(&plugin.version, &floor)) && (!require_unchanged || fv::text(doc.member("soundChanges")).is_empty())
}

/// `to` is a dotted version of `from`'s major version and not older than it.
fn in_line(from: &str, to: &str) -> bool {
    let major = |v: &str| v.split('.').next().map(|m| m.trim_start_matches('0').to_owned());
    dotted_version(from) && dotted_version(to) && major(from) == major(to) && !older(to, from)
}

/// A document's nodes' plugins, each with where it was saved from; none for a node that does not name one.
fn plugins_in(doc: &Value) -> Vec<Option<(PluginKey, String)>> {
    fv::elements(doc.member("nodes"))
        .iter()
        .map(|node| {
            let of = |k: &str| fv::text(node.member("plugin").and_then(|p| p.member(k)));
            let key = (of("format"), of("id"), of("version"));
            let named = matches!(key.0.as_str(), "clap" | "lv2") && !key.1.is_empty() && !key.2.is_empty();
            named.then(|| (key, of("pathHint")))
        })
        .collect()
}

impl Session {
    /// The publisher's claim that `to` opens state saved with `plugin`, by a key trusted for plugins (`claim_with`).
    pub(super) fn version_claim(&self, plugin: &PluginVersion, to: &str) -> Result<Option<VersionClaim>, String> {
        let keys = self.trusted_keys().map_err(|e| match e {
            super::TrustError::Invalid(m) | super::TrustError::Failed(m) => m,
        })?;
        let trusted = keys.into_iter().filter(|k| !k.revoked && k.scope.iter().any(|s| s == "plugins")).map(|k| k.key).collect();
        claim_with(plugin, to, &trusted, true, &|build| self.build_digest(&build.to_string_lossy(), false))
    }

    /// The newest installed version of `plugin` that says it opens its state, or that it also sounds the same (`same_sound`).
    fn newest_claimed(&self, plugin: &PluginVersion, same_sound: bool) -> Option<(String, VersionClaim)> {
        newer_installed(plugin).into_iter().find_map(|v| {
            let claim = self.version_claim(plugin, &v).ok().flatten()?;
            (!same_sound || claim.sound_changes.is_empty()).then_some((v, claim))
        })
    }

    /// The bundled plugin's version, name and path for `(format, id)`, if a bundled CLAP build for it is present (#996, #1026).
    fn bundled_info(&self, format: &str, id: &str) -> Option<(String, String, PathBuf)> {
        let (path, version, name) = super::hosts::bundled_plugin_descriptor_in(&self.hosts.bundled_plugins, format, id)?;
        (!version.is_empty()).then_some((version, name, path))
    }

    /// Whether `path` lives inside one of the bundled plugin directories.
    fn in_bundled_dir(&self, path: &Path) -> bool {
        self.hosts.bundled_plugins.iter().filter_map(|r| std::fs::canonicalize(r).ok()).any(|r| path.starts_with(&r))
    }

    /// The newest installed (or bundled, when `bundled` is provided) version that plays a sound saved with `plugin` on its
    /// own (#988, #996, #1026): first preferring versions with no `soundChanges` (claimed same-sound, same-line unchanged,
    /// or same-line bundled), and falling back to the newest same-line version whose `opensStateFrom` allows
    /// `plugin.version` even if it carries a cumulative `soundChanges` note.
    fn newest_automatic_with(&self, plugin: &PluginVersion, bundled: Option<String>) -> Option<String> {
        let installed = newer_installed(plugin);
        let claimed = self.newest_claimed(plugin, true).map(|(v, _)| v);
        let unchanged = installed.iter().find(|v| same_line(plugin, v, true)).cloned();
        let bundled = bundled.filter(|v| older(&plugin.version, v) && in_line(&plugin.version, v));
        let best_unchanged = [claimed, unchanged, bundled].into_iter().flatten().reduce(|a, b| if older(&a, &b) { b } else { a });
        best_unchanged.or_else(|| installed.into_iter().find(|v| same_line(plugin, v, false)))
    }

    fn newest_automatic(&self, plugin: &PluginVersion, check_bundled: bool) -> Option<String> {
        let bundled = check_bundled.then(|| self.bundled_info(&plugin.format, &plugin.id)).flatten().map(|(v, _, _)| v);
        self.newest_automatic_with(plugin, bundled)
    }

    /// The newest already-installed version of `(format, id)` that is newer than `version` and
    /// sound-compatible with it (#1037): either a trusted publisher claim with no `soundChanges`,
    /// or a same-major-line installed build whose `opensStateFrom` allows `version` with no `soundChanges`.
    pub(super) fn sound_compatible_installed(&self, format: &str, id: &str, version: &str) -> Option<String> {
        let plugin = PluginVersion { format: format.to_owned(), id: id.to_owned(), version: version.to_owned() };
        let claimed = self.newest_claimed(&plugin, true).map(|(v, _)| v);
        let unchanged = newer_installed(&plugin).into_iter().find(|v| same_line(&plugin, v, true));
        [claimed, unchanged].into_iter().flatten().reduce(|a, b| if older(&a, &b) { b } else { a })
    }

    /// Whether this version of the plugin is installed: in the store, among the bundled plugins, or where it was saved from.
    pub(super) fn version_here(&self, (format, id, version): &PluginKey, hint: &str) -> bool {
        if Session::stored_plugin(format, id, version).is_some() {
            return true;
        }
        if let Some(at) = self.saved_build(hint) {
            // shortcut: a build outside the bundled directories is taken to be the version saved with it, as reading its
            // version would load it in this process; one inside bundled_plugins is checked via the mtime-cached descriptor.
            if !self.in_bundled_dir(&at) {
                return true;
            }
            return super::hosts::plugin_descriptors(&at).iter().any(|(d, v, _)| d == id && v == version);
        }
        super::hosts::bundled_plugin_version_in(&self.hosts.bundled_plugins, format, id, version).is_some()
    }

    /// The other version that plays a sound saved with `key`: the one the user chose for its library, else, when the saved one
    /// is not here, the newest installed (or bundled) that opens its state.
    /// When `preloaded_bundled` is `Some(v)`, uses that already-inspected bundled version instead of scanning `bundled_plugins`.
    fn version_played_inner(&self, key: &PluginKey, hint: &str, library: &str, chosen: &[Override], preloaded_bundled: Option<Option<String>>) -> Option<String> {
        let plugin = PluginVersion { format: key.0.clone(), id: key.1.clone(), version: key.2.clone() };
        let for_library = chosen.iter().find(|o| o.library == library && o.plugin == *key).map(|o| &o.to);
        if let Some(to) = for_library {
            if Session::stored_plugin(&key.0, &key.1, to).is_some() && self.version_claim(&plugin, to).ok().flatten().is_some() {
                return Some(to.clone());
            }
        }
        if Session::stored_plugin(&key.0, &key.1, &key.2).is_some() {
            return None;
        }
        // Check a saved build on disk before scanning the bundled folder so non-store builds never trigger BUNDLED_READS.
        if let Some(at) = self.saved_build(hint) {
            if !self.in_bundled_dir(&at) {
                return None;
            }
            let bundled_ver = super::hosts::plugin_descriptors(&at).into_iter().find(|(d, v, _)| d == &key.1 && !v.is_empty()).map(|(_, v, _)| v);
            if bundled_ver.as_deref() == Some(key.2.as_str()) {
                return None;
            }
            return self.newest_automatic_with(&plugin, bundled_ver);
        }
        let bundled_ver = match preloaded_bundled {
            Some(v) => v,
            None => self.bundled_info(&key.0, &key.1).map(|(v, _, _)| v),
        };
        if bundled_ver.as_deref() == Some(key.2.as_str()) {
            return None;
        }
        self.newest_automatic_with(&plugin, bundled_ver)
    }

    fn version_played(&self, key: &PluginKey, hint: &str, library: &str, chosen: &[Override]) -> Option<String> {
        self.version_played_inner(key, hint, library, chosen, None)
    }

    /// Whether another installed version plays a node saved with `key` in the folder `root` (`version_played`).
    pub(super) fn played_by_another(&self, key: &PluginKey, hint: &str, root: &Path) -> bool {
        let library = library_of(root);
        let chosen = if library.is_empty() { Vec::new() } else { overrides() };
        self.version_played(key, hint, &library, &chosen).is_some()
    }

    fn version_played_once(&self, key: &PluginKey, hint: &str, library: &str, chosen: &[Override], preloaded_bundled: Option<Option<String>>, known: &mut Played) -> Option<String> {
        known.entry((library.to_owned(), key.clone(), hint.to_owned())).or_insert_with(|| self.version_played_inner(key, hint, library, chosen, preloaded_bundled)).clone()
    }

    /// `doc`, the Performance or Sound in the folder `root`, with each plugin that another version plays (`version_played`)
    /// named at that version, and as saved under the node's `pinned`; none when all play as saved.
    pub(super) fn with_newer(&self, root: &Path, doc: &Value, known: &mut Played) -> Result<Option<Value>, String> {
        if fv::elements(doc.member("nodes")).iter().any(|n| n.member("pinned").is_some()) {
            return Err(bad("unknown or duplicate field")); // this reader's own, never a file's
        }
        let library = library_of(root);
        let chosen = if library.is_empty() { Vec::new() } else { overrides() };
        let mut with = Vec::new();
        for plugin in plugins_in(doc) {
            with.push(plugin.and_then(|(key, hint)| {
                let to = self.version_played_once(&key, &hint, &library, &chosen, None, known)?;
                let build = Session::stored_plugin(&key.0, &key.1, &to)
                    .or_else(|| self.saved_build(&hint).filter(|at| self.in_bundled_dir(at) && super::hosts::plugin_descriptors(at).iter().any(|(d, v, _)| d == &key.1 && v == &to)))
                    .or_else(|| self.bundled_info(&key.0, &key.1).filter(|(v, _, _)| *v == to).map(|(_, _, p)| p))?;
                Some((to, build))
            }));
        }
        if with.iter().all(Option::is_none) {
            return Ok(None);
        }
        let mut doc = doc.clone();
        let nodes = match &mut doc {
            Value::Object(members) => members.iter_mut().find(|(k, _)| k == "nodes").map(|(_, v)| v),
            _ => None,
        };
        if let Some(Value::Array(nodes)) = nodes {
            for (node, with) in nodes.iter_mut().zip(with) {
                let (Some((to, build)), Value::Object(members)) = (with, node) else { continue };
                let Some((_, plugin)) = members.iter_mut().find(|(k, _)| k == "plugin") else { continue };
                let saved = plugin.clone();
                if let Value::Object(p) = plugin {
                    let mut had_hint = false;
                    for (k, v) in p.iter_mut() {
                        match k.as_str() {
                            "version" => *v = Value::String(to.clone()),
                            "pathHint" => {
                                *v = Value::String(build.to_string_lossy().into_owned());
                                had_hint = true;
                            }
                            _ => {}
                        }
                    }
                    if !had_hint {
                        p.push(("pathHint".into(), Value::String(build.to_string_lossy().into_owned())));
                    }
                }
                members.push(("pinned".into(), saved));
            }
        }
        Ok(Some(doc))
    }

    /// Whether every absent plugin of the document has another installed or bundled version that plays it (`library.query`'s `missing`).
    /// Reuses `bundled_versions` already looked up by `library_query` so bundled folders are scanned at most once per plugin ID.
    pub(super) fn plays_whole(
        &self,
        root: &str,
        plugins: &BTreeSet<PluginKey>,
        chosen: &[Override],
        bundled_versions: &BTreeMap<(String, String), Option<String>>,
        known: &mut Played,
    ) -> bool {
        let library = library_of(Path::new(root));
        plugins.iter().all(|p| {
            let bundled = bundled_versions.get(&(p.0.clone(), p.1.clone())).cloned().flatten();
            self.version_played_once(p, "", &library, chosen, Some(bundled), known).is_some()
        })
    }

    pub(super) fn chosen_versions() -> Vec<Override> {
        overrides()
    }

    /// What a document's plugins are played by: another version in place of one it names where the user chose it for the
    /// library, beside it where it stands in for one not here (so neither is removed as unused).
    pub(super) fn played_versions(&self, pins: BTreeSet<PluginKey>, library: &str, chosen: &[Override], known: &mut BTreeMap<(PluginKey, String), Option<String>>) -> BTreeSet<PluginKey> {
        let mut out = BTreeSet::new();
        for key in pins {
            let to = known.entry((key.clone(), library.to_owned())).or_insert_with(|| self.version_played(&key, "", library, chosen)).clone();
            let by_choice = chosen.iter().any(|o| o.library == library && o.plugin == key && Some(&o.to) == to.as_ref());
            if let Some(to) = to {
                out.insert((key.0.clone(), key.1.clone(), to));
            }
            if !by_choice {
                out.insert(key);
            }
        }
        out
    }

    /// `plugins.compatibilityReport`: each plugin version sounds here were saved with that is not installed, or that a newer
    /// installed version opens the state of. With `open`, only those the open Performance is silent for want of.
    pub fn compatibility_report(&mut self, open: bool) -> Result<CompatReport, String> {
        let mut report = CompatReport::default();
        let mut groups: BTreeMap<PluginKey, (CompatPlugin, BTreeSet<String>)> = BTreeMap::new();
        if open {
            for (node, plugin) in self.absent_plugins() {
                groups.entry(key_of(&plugin)).or_default().0.nodes.push(node);
            }
        } else {
            let open_id = self.performance.info.id.clone();
            for (item, document) in self.sound_documents()? {
                let doc = read_bounded(&document, 4 * 1024 * 1024).ok().and_then(|b| json::parse(&b)).filter(|d| matches!(d.member("nodes"), Some(Value::Array(_))));
                let Some(doc) = doc else {
                    report.unreadable.push(if item.name.is_empty() { "Untitled".into() } else { item.name });
                    continue;
                };
                let mut listed = BTreeSet::new();
                for (key, hint) in plugins_in(&doc).into_iter().take(256).flatten() {
                    let (group, hints) = groups.entry(key.clone()).or_default();
                    hints.insert(hint);
                    if listed.insert(key) {
                        group.items.push(CompatItem {
                            id: item.id.clone(),
                            name: item.name.clone(),
                            kind: item.kind.clone(),
                            library: item.library.clone(),
                            read_only: locked(&item),
                            open: !open_id.is_empty() && item.id == open_id && item.library.is_empty(),
                        });
                    }
                }
            }
        }
        let installed = self.libraries()?;
        let chosen = overrides();
        for (key, (mut group, hints)) in groups {
            let plugin = PluginVersion { format: key.0.clone(), id: key.1.clone(), version: key.2.clone() };
            group.to = self.newest_claimed(&plugin, false);
            let here = !open && (self.version_here(&key, "") || hints.iter().any(|h| self.version_here(&key, h)));
            for item in group.items.iter().filter(|i| !i.library.is_empty()) {
                if let Some(l) = group.libraries.iter_mut().find(|l| l.id == item.library) {
                    l.items += 1;
                    continue;
                }
                group.libraries.push(CompatLibrary {
                    id: item.library.clone(),
                    name: installed.iter().find(|l| l.id == item.library).map_or_else(|| item.library.clone(), |l| l.name.clone()),
                    items: 1,
                    using: chosen.iter().find(|o| o.library == item.library && o.plugin == key).map(|o| o.to.clone()).unwrap_or_default(),
                });
            }
            if !here && !open {
                group.automatic = self.newest_automatic(&plugin, true).unwrap_or_default();
            }
            group.status = match (here, group.to.is_some() || !group.automatic.is_empty()) {
                (true, true) => "outdated",
                (true, false) => continue,
                (false, true) => "upgradeable",
                (false, false) => "missing",
            };
            let name = |version: &str| store_folder(&key.0, &key.1, version).map(|f| stored_identity(&f)).ok().filter(|p| p.id == key.1).map(|p| p.name);
            let bundled_name = || self.bundled_info(&key.0, &key.1).filter(|(v, n, _)| *v == group.automatic && !n.is_empty()).map(|(_, n, _)| n);
            group.name = group.to.as_ref().and_then(|(v, _)| name(v)).or_else(|| (!group.automatic.is_empty()).then(|| name(&group.automatic).or_else(bundled_name)).flatten()).or_else(|| name(&key.2)).filter(|n| !n.is_empty()).unwrap_or_else(|| key.1.clone());
            group.plugin = plugin;
            report.plugins.push(group);
        }
        report.plugins.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.plugin.id.cmp(&b.plugin.id)).then_with(|| a.plugin.version.cmp(&b.plugin.version)));
        Ok(report)
    }

    /// `plugins.upgradeItems`: moves items to a newer installed version that says it opens their state (a version job, so all
    /// or none are put in place and it can be undone), and sets or takes back that choice for read-only libraries.
    pub fn upgrade_items(&mut self, mut asked: Upgrade) -> Result<UpgradeStarted, VersionError> {
        if self.version_job_running() {
            return Err(VersionError::Busy("a version job is running; wait for it to finish".into()));
        }
        let going_back = !asked.revert.is_empty() && asked.libraries.is_empty() && asked.items.is_empty() && !asked.all_user;
        let (plugin, to) = (&asked.plugin, &asked.to);
        if !older(&plugin.version, to) {
            return Err(VersionError::Invalid(format!("only a newer version than {} can be moved to", plugin.version)));
        }
        // Going back is always possible, also when the newer version is gone.
        if !going_back {
            if Session::stored_plugin(&plugin.format, &plugin.id, to).is_none() {
                return Err(VersionError::Invalid(format!("{} {to} is not installed here", plugin.id)));
            }
            if self.version_claim(plugin, to).map_err(VersionError::Failed)?.is_none() {
                return Err(VersionError::Invalid(format!("{} {to} does not say it opens sounds saved with {}", plugin.id, plugin.version)));
            }
        }
        let key = key_of(plugin);
        if asked.all_user {
            for (item, document) in self.sound_documents().map_err(VersionError::Failed)? {
                let doc = read_bounded(&document, 4 * 1024 * 1024).ok().and_then(|b| json::parse(&b));
                if !locked(&item) && doc.is_some_and(|d| plugins_in(&d).into_iter().flatten().any(|(k, _)| k == key)) {
                    asked.items.push(item.id);
                }
            }
        }
        let installed: BTreeSet<String> = self.libraries().map_err(VersionError::Failed)?.into_iter().map(|l| l.id).collect();
        if let Some(l) = asked.libraries.iter().find(|l| !installed.contains(*l)) {
            return Err(VersionError::Invalid(format!("{l} is not an installed library")));
        }
        if asked.items.is_empty() && asked.libraries.is_empty() && asked.revert.is_empty() && !asked.all_user {
            return Err(VersionError::Invalid("which items or libraries to move".into()));
        }
        let mut out = UpgradeStarted { items: asked.items.len() as u32, ..Default::default() };
        if asked.dry_run {
            if !asked.items.is_empty() {
                let scope = VersionScope { items: asked.items, ..Default::default() };
                out.job = Some(self.plan_version_move(asked.plugin, asked.to, scope)?);
            }
            return Ok(out);
        }
        let before = overrides();
        let mut after = before.clone();
        after.retain(|o| installed.contains(&o.library) && !(o.plugin == key && (asked.libraries.contains(&o.library) || asked.revert.contains(&o.library))));
        after.extend(asked.libraries.iter().collect::<BTreeSet<_>>().into_iter().map(|l| Override { library: l.clone(), plugin: key.clone(), to: asked.to.clone() }));
        let choosing = !asked.libraries.is_empty() || !asked.revert.is_empty();
        if choosing {
            write_overrides(&after).map_err(VersionError::Failed)?;
            // Read ahead with the version from before the choice: read again when asked for.
            self.performance.prepared = None;
            self.performance.prepared_opportunistic = false;
            self.performance.prepared_more.clear();
        }
        if asked.items.is_empty() {
            out.pruned = asked.prune.then(|| self.prune_version(&asked.plugin));
            return Ok(out);
        }
        match self.move_versions(asked.plugin.clone(), asked.to, asked.items, false) {
            Ok(job) => {
                self.versions.prune = asked.prune.then_some((job, asked.plugin));
                out.job = Some(job);
                Ok(out)
            }
            Err(e) => {
                if choosing {
                    let _ = write_overrides(&before); // all of it or none
                }
                Err(e)
            }
        }
    }

    /// Removes a version nothing uses any more. A kept move does not hold it, as `plugins.removeUnused` has it: the user asked
    /// for it to go with the move, and undoing the move then wants it installed again.
    pub(super) fn prune_version(&mut self, plugin: &PluginVersion) -> Pruned {
        let refused = |why: String| Pruned { removed: false, kept_by: vec![KeptBy { kind: "refused".into(), name: why }] };
        let installed = match self.installed_plugins() {
            Ok(all) => all.into_iter().find(|p| p.format == plugin.format && p.id == plugin.id && p.version == plugin.version),
            Err(e) => return refused(e),
        };
        let Some(old) = installed else { return Pruned::default() }; // never was here
        let kept_by: Vec<KeptBy> = old.kept_by.into_iter().filter(|k| k.kind != "move").collect();
        if !kept_by.is_empty() {
            return Pruned { removed: false, kept_by };
        }
        match self.remove_plugin_inner(&plugin.format, &plugin.id, &plugin.version, "", false) {
            Ok(()) => Pruned { removed: true, kept_by },
            Err(e) => refused(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::in_line;

    #[test]
    fn a_newer_version_of_the_same_major_is_in_line() {
        for (from, to) in [("0.1.5", "0.1.6"), ("0.1.5", "0.2.0"), ("1.0.0", "1.2.0"), ("1.2.3", "1.3.0"), ("1.2.3", "1.2.3"), ("1", "1.0.1"), ("0.1.9", "0.1.10")] {
            assert!(in_line(from, to), "{from} -> {to}");
        }
        for (from, to) in [("0.1.5", "0.1.4"), ("1.0.0", "2.0.0"), ("1.2.3", "0.9.9"), ("0.9.0", "1.0.0"), ("1.0.0", "1.1.0-beta"), ("1.0", "1.x")] {
            assert!(!in_line(from, to), "{from} -> {to}");
        }
    }
}

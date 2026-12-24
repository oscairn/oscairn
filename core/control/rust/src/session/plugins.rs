// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugin store (RFC 0006, RFC 0043): `plugins.list`, `plugins.addBuild`, `plugins.remove`,
//! `plugins.keep` and `plugins.removeUnused`, ported from `core/control/src/performance.cpp`.

use super::packages_read::{asset_roots, bad, dir_bytes, store_folder, stored_builds};
use super::Session;
use crate::files::info::read_bounded;
use crate::files::library::LibraryItem;
use crate::files::versions::PluginVersion;
use crate::files::{build_inside, data_home, item_types, real_folder, repository, signing, write_atomically};
use crate::json::{self, quote, Value};
use oscairn_package::rules::{known_platform, platform};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) type PluginKey = (String, String, String);

/// Why a plugin version is kept (`Control::KeptBy`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptBy {
    pub kind: String,
    pub name: String,
}

/// One installed plugin version in the store (`Control::InstalledPlugin`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledPlugin {
    pub format: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub platforms: Vec<String>,
    pub bytes: u64,
    pub used_by: Vec<String>,
    pub open: bool,
    pub license: String,
    pub opens_state_from: String,
    pub sound_changes: String,
    pub claim_key: String,
    pub kept: bool,
    pub newest: bool,
    pub kept_by: Vec<KeptBy>,
}

/// One candidate or processed plugin version for `plugins.removeUnused` (`Control::UnusedPlugin`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnusedPlugin {
    pub format: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub bytes: u64,
    pub removed: bool,
    pub kept_by: Vec<KeptBy>,
}

fn text(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad("expected string")),
    }
}

fn field<'a>(v: Option<&'a Value>, key: &str) -> Result<&'a Value, String> {
    v.and_then(|o| o.member(key)).ok_or_else(|| bad(format!("missing {key}")))
}

fn stored_identity_full(folder: &Path) -> InstalledPlugin {
    let mut p = InstalledPlugin::default();
    let Ok(bytes) = read_bounded(&folder.join("plugin.json"), 64 * 1024) else { return p };
    let Some(doc) = json::parse(&bytes) else { return p };
    let parse = || -> Result<InstalledPlugin, String> {
        let mut out = InstalledPlugin {
            format: text(Some(field(Some(&doc), "format")?))?,
            id: text(Some(field(Some(&doc), "id")?))?,
            version: text(Some(field(Some(&doc), "version")?))?,
            name: text(Some(field(Some(&doc), "name")?))?,
            license: text(Some(field(Some(&doc), "license")?))?,
            ..Default::default()
        };
        if let Some(Value::String(from)) = doc.member("opensStateFrom") {
            out.opens_state_from = from.clone();
            out.claim_key = text(Some(field(Some(&doc), "claimKey")?))?;
            if let Some(Value::String(changes)) = doc.member("soundChanges") {
                out.sound_changes = changes.clone();
            }
        }
        if matches!(doc.member("kept"), Some(Value::Bool(true))) {
            out.kept = true;
        }
        Ok(out)
    };
    if let Ok(parsed) = parse() {
        p = parsed;
    } else {
        p.id.clear();
    }
    p
}

fn write_identity(folder: &Path, p: &InstalledPlugin) -> Result<(), String> {
    let claim = if p.opens_state_from.is_empty() {
        String::new()
    } else {
        let changes = if p.sound_changes.is_empty() {
            String::new()
        } else {
            format!(r#","soundChanges":{}"#, quote(&p.sound_changes))
        };
        format!(r#","opensStateFrom":{}{changes},"claimKey":{}"#, quote(&p.opens_state_from), quote(&p.claim_key))
    };
    let kept = if p.kept { r#","kept":true"# } else { "" };
    let identity = format!(
        r#"{{"format":{},"id":{},"version":{},"name":{},"license":{}{claim}{kept}}}"#,
        quote(&p.format),
        quote(&p.id),
        quote(&p.version),
        quote(&p.name),
        quote(&p.license),
    );
    write_atomically(&folder.join("plugin.json"), &(identity + "\n"))
}

fn stored_signed_by(format: &str, id: &str, version: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let Ok(builds) = stored_builds(format, id, version) else { return false };
    for build in builds.values() {
        let mut sig = build.as_os_str().to_owned();
        sig.push(".sig");
        if signing::read_signatures(Path::new(&sig)).is_ok_and(|list| list.iter().any(|s| s.key == key)) {
            return true;
        }
    }
    false
}

fn pins_of(doc: &Value) -> Result<BTreeSet<PluginKey>, String> {
    let Some(Value::Array(nodes)) = doc.member("nodes") else { return Err(bad("no nodes list")) };
    if nodes.len() > 256 {
        return Err(bad("too many nodes"));
    }
    let mut plugins = BTreeSet::new();
    for node in nodes {
        let plugin = node.member("plugin");
        let format = text(Some(field(plugin, "format")?))?;
        let id = text(Some(field(plugin, "id")?))?;
        let version = text(Some(field(plugin, "version")?))?;
        if format.is_empty() || id.is_empty() || version.is_empty() {
            return Err(bad("a node names no plugin"));
        }
        plugins.insert((format, id, version));
    }
    Ok(plugins)
}

fn build_bytes(path: &Path) -> u64 {
    match fs::metadata(path) {
        Ok(m) if m.is_file() => m.len(),
        Ok(m) if m.is_dir() => dir_bytes(path),
        _ => 0,
    }
}

fn copy_entry(from: &Path, to: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(from).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err(bad(format!("a link in the build: {}", from.display())));
    }
    if meta.is_file() {
        fs::copy(from, to).map_err(|e| e.to_string())?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(to).map_err(|e| e.to_string())?;
        for entry in fs::read_dir(from).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_entry(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn build_signatures(build: &Path, format: &str, id: &str, version: &str, for_platform: &str, digest: &str) -> Vec<signing::Signature> {
    let message = signing::build_message(format, id, version, for_platform, digest);
    let mut sig = build.as_os_str().to_owned();
    sig.push(".sig");
    signing::read_signatures(Path::new(&sig))
        .map(|list| list.into_iter().filter(|s| signing::verify(s, &message)).collect())
        .unwrap_or_default()
}

fn store_build(
    format: &str,
    id: &str,
    version: &str,
    name: &str,
    for_platform: &str,
    build: &Path,
    signatures: &[signing::Signature],
) -> Result<(), String> {
    let folder = store_folder(format, id, version)?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let mut identity = stored_identity_full(&folder);
    if identity.id != id || identity.version != version || identity.format != format {
        identity = InstalledPlugin::default();
    }
    identity.format = format.to_owned();
    identity.id = id.to_owned();
    identity.version = version.to_owned();
    identity.name = name.to_owned();
    write_identity(&folder, &identity)?;
    let partial = folder.join(format!(".{for_platform}.partial"));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    let filename = build.file_name().ok_or_else(|| bad(format!("not a CLAP build: {}", build.display())))?;
    copy_entry(build, &partial.join(filename))?;
    if let Some(parent) = build.parent() {
        let layouts = parent.join("Layouts");
        if fs::symlink_metadata(&layouts).is_ok_and(|m| m.file_type().is_dir()) {
            copy_entry(&layouts, &partial.join("Layouts"))?;
        }
    }
    if !signatures.is_empty() {
        let mut sig_name = filename.to_os_string();
        sig_name.push(".sig");
        signing::write_signatures(&partial.join(sig_name), signatures)?;
    }
    crate::files::versions::sync_tree(&partial);
    let target = folder.join(for_platform);
    let _ = fs::remove_dir_all(&target);
    fs::rename(&partial, &target).map_err(|e| e.to_string())?;
    crate::files::versions::sync_path(&folder);
    Ok(())
}

fn check_no_symlinks(root: &Path) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let ft = entry.file_type().map_err(|e| e.to_string())?;
            if ft.is_symlink() {
                return Err(bad(format!("a link in the build: {}", path.display())));
            }
            if ft.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(())
}

impl Session {
    /// The library's Performances and Sounds, the items that name plugin versions, each with its document.
    pub(super) fn sound_documents(&mut self) -> Result<Vec<(LibraryItem, PathBuf)>, String> {
        let lib = self.library()?;
        let document = |item: &LibraryItem| {
            let t = item_types::item_type(&lib.types, &item.kind)?;
            (t.format == "oscairn.performance" || t.format == "oscairn.sound").then(|| Path::new(&item.path).join(&t.document))
        };
        Ok(lib.items().iter().filter_map(|item| Some((item.clone(), document(item)?))).collect())
    }

    /// `Session::installedPlugins` (`plugins.list`).
    pub fn installed_plugins(&mut self) -> Result<Vec<InstalledPlugin>, String> {
        let mut uses: Vec<(String, BTreeSet<PluginKey>)> = Vec::new();
        let mut unreadable: Vec<String> = Vec::new();

        for folder in self.library_folders()? {
            let p = Path::new(&folder);
            if fs::read_dir(p).is_err() || !fs::metadata(p).is_ok_and(|m| m.is_dir()) {
                unreadable.push(folder);
            }
        }

        let chosen = Session::chosen_versions();
        let mut played = BTreeMap::new();
        for (item, doc_path) in self.sound_documents()? {
            let label = if item.name.is_empty() { "Untitled".to_owned() } else { item.name };
            let parsed = read_bounded(&doc_path, 4 * 1024 * 1024)
                .and_then(|b| json::parse(&b).ok_or_else(|| bad("not JSON")))
                .and_then(|d| pins_of(&d));
            match parsed {
                Ok(plugins) => uses.push((label, self.played_versions(plugins, &item.library, &chosen, &mut played))),
                Err(_) => unreadable.push(label),
            }
        }

        let home = data_home()?;
        let mut outside: Vec<(String, BTreeSet<PluginKey>)> = Vec::new();
        for folder in asset_roots(&home.join("assets")).into_keys() {
            if !folder.exists() && folder.parent().is_some_and(Path::exists) {
                continue;
            }
            let folder_str = folder.to_string_lossy().into_owned();
            let parsed = read_bounded(&folder.join("performance.json"), 4 * 1024 * 1024)
                .and_then(|b| json::parse(&b).ok_or_else(|| bad("not JSON")))
                .and_then(|d| pins_of(&d));
            match parsed {
                Ok(plugins) => outside.push((folder_str, self.played_versions(plugins, "", &chosen, &mut played))),
                Err(_) => unreadable.push(folder_str),
            }
        }

        let mut moved: Vec<(String, PluginKey)> = Vec::new();
        if let Ok(dir) = fs::read_dir(home.join("Moves")) {
            for entry in dir.flatten() {
                let path = entry.path();
                let leaf = entry.file_name().to_string_lossy().into_owned();
                if !entry.file_type().is_ok_and(|t| t.is_dir()) || leaf.starts_with('.') {
                    continue;
                }
                let parsed = read_bounded(&path.join("move.json"), 1024 * 1024)
                    .and_then(|b| json::parse(&b).ok_or_else(|| bad("not JSON")))
                    .and_then(|d| {
                        let date = text(Some(field(Some(&d), "date")?))?;
                        let plugin = field(Some(&d), "plugin")?;
                        Ok((
                            date,
                            (
                                text(Some(field(Some(plugin), "format")?))?,
                                text(Some(field(Some(plugin), "id")?))?,
                                text(Some(field(Some(plugin), "version")?))?,
                            ),
                        ))
                    });
                match parsed {
                    Ok(item) => moved.push(item),
                    Err(_) => unreadable.push(format!("kept move {leaf}")),
                }
            }
        }

        let mut undoing = BTreeSet::new();
        for step in &self.undo {
            step.held_paths(&mut undoing);
        }
        for step in &self.redo {
            step.held_paths(&mut undoing);
        }
        let mut set_aside = BTreeSet::new();
        if let Some(a) = &self.audition {
            a.held_paths(&mut set_aside);
        }

        let this_platform = platform();
        let mut out: Vec<InstalledPlugin> = Vec::new();
        for format in ["clap", "lv2"] {
            let root = home.join("Plugins").join(format);
            let Ok(dir) = fs::read_dir(&root) else { continue };
            for entry in dir.flatten() {
                let entry_path = entry.path();
                let leaf = entry.file_name().to_string_lossy().into_owned();
                let is_dir = fs::metadata(&entry_path).is_ok_and(|m| m.is_dir());
                if is_dir && leaf.starts_with('.') && leaf.len() > 9 && leaf.ends_with(".removing") {
                    let _ = fs::remove_dir_all(&entry_path);
                }
                if !is_dir || leaf.starts_with('.') {
                    continue;
                }
                let mut p = stored_identity_full(&entry_path);
                if p.id.is_empty() || p.format != format || store_folder(&p.format, &p.id, &p.version)? != entry_path {
                    continue;
                }
                if !p.claim_key.is_empty() && !stored_signed_by(&p.format, &p.id, &p.version, &p.claim_key) {
                    p.opens_state_from.clear();
                    p.sound_changes.clear();
                    p.claim_key.clear();
                }
                for (for_platform, build) in stored_builds(&p.format, &p.id, &p.version)? {
                    p.platforms.push(for_platform);
                    p.bytes = p.bytes.saturating_add(build_bytes(&build));
                }
                let key = (p.format.clone(), p.id.clone(), p.version.clone());
                for (name, plugins) in &uses {
                    if plugins.contains(&key) {
                        p.used_by.push(name.clone());
                    }
                }
                let here = real_folder(&entry_path.join(&this_platform));
                for &node_id in self.nodes.keys() {
                    if let Some(node) = self.graph.node(node_id) {
                        if node.host.failure().is_empty() && node.host.descriptor(|d| build_inside(&d.path.to_string_lossy(), &here)) {
                            p.open = true;
                        }
                    }
                }
                for name in &p.used_by {
                    p.kept_by.push(KeptBy { kind: "item".into(), name: name.clone() });
                }
                if p.open {
                    p.kept_by.push(KeptBy { kind: "open".into(), name: "the open Performance".into() });
                }
                if undoing.iter().any(|x| build_inside(x, &here)) {
                    p.kept_by.push(KeptBy { kind: "undo".into(), name: "the open Performance's undo history".into() });
                }
                if set_aside.iter().any(|x| build_inside(x, &here)) {
                    p.kept_by.push(KeptBy { kind: "audition".into(), name: "the Performance set aside for an audition".into() });
                }
                for (folder, plugins) in &outside {
                    if plugins.contains(&key) {
                        p.kept_by.push(KeptBy { kind: "outside".into(), name: folder.clone() });
                    }
                }
                for (date, plugin) in &moved {
                    if plugin == &key {
                        p.kept_by.push(KeptBy { kind: "move".into(), name: date.clone() });
                    }
                }
                if p.kept {
                    p.kept_by.push(KeptBy { kind: "kept".into(), name: String::new() });
                }
                for what in &unreadable {
                    p.kept_by.push(KeptBy { kind: "unreadable".into(), name: what.clone() });
                }
                out.push(p);
            }
        }

        let versions: Vec<(String, String, String)> = out.iter().map(|p| (p.format.clone(), p.id.clone(), p.version.clone())).collect();
        for p in &mut out {
            p.newest = !versions.iter().any(|(f, i, v)| f == &p.format && i == &p.id && repository::older(&p.version, v));
        }
        out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
        Ok(out)
    }

    /// `Session::removePlugin` (`plugins.remove`).
    pub fn remove_plugin(&mut self, format: &str, id: &str, version: &str, for_platform: &str) -> Result<(), String> {
        self.remove_plugin_inner(format, id, version, for_platform, false)
    }

    /// `Session::keepPlugin` (`plugins.keep`).
    pub fn keep_plugin(&mut self, plugin: &PluginVersion, keep: bool) -> Result<(), String> {
        let folder = store_folder(&plugin.format, &plugin.id, &plugin.version)?;
        let mut p = stored_identity_full(&folder);
        if p.id != plugin.id || p.version != plugin.version || p.format != plugin.format {
            return Err(bad("that plugin is not installed"));
        }
        p.kept = keep;
        write_identity(&folder, &p)
    }

    /// `Session::removeUnusedPlugins` (`plugins.removeUnused`).
    pub fn remove_unused_plugins(&mut self, remove: &[PluginVersion]) -> Result<Vec<UnusedPlugin>, String> {
        if self.version_job_running() {
            return Err(bad("a version job is running; wait for it to finish"));
        }
        let is_unused = |p: &InstalledPlugin| p.kept_by.is_empty() && !p.newest;
        let mut out = Vec::new();
        if remove.is_empty() {
            for p in self.installed_plugins()? {
                if is_unused(&p) {
                    out.push(UnusedPlugin {
                        format: p.format,
                        id: p.id,
                        version: p.version,
                        name: p.name,
                        bytes: p.bytes,
                        removed: false,
                        kept_by: Vec::new(),
                    });
                }
            }
            return Ok(out);
        }
        for r in remove {
            let all = self.installed_plugins()?;
            let Some(p) = all.into_iter().find(|q| q.format == r.format && q.id == r.id && q.version == r.version) else {
                return Err(bad(format!("{} {} is not installed", r.id, r.version)));
            };
            let unused = is_unused(&p);
            let mut u = UnusedPlugin {
                format: p.format.clone(),
                id: p.id.clone(),
                version: p.version.clone(),
                name: p.name.clone(),
                bytes: p.bytes,
                removed: false,
                kept_by: p.kept_by,
            };
            if p.newest {
                u.kept_by.push(KeptBy { kind: "newest".into(), name: String::new() });
            }
            if unused {
                match self.remove_plugin_inner(&p.format, &p.id, &p.version, "", false) {
                    Ok(()) => u.removed = true,
                    Err(e) => u.kept_by.push(KeptBy { kind: "refused".into(), name: e }),
                }
            }
            out.push(u);
        }
        Ok(out)
    }

    /// `Session::addPluginBuild` (`plugins.addBuild`).
    pub fn add_plugin_build(&mut self, format: &str, id: &str, version: &str, for_platform: &str, path: &str) -> Result<(), String> {
        if format != "clap" {
            return Err(bad("only CLAP plugin builds can be added; LV2 plugins are installed on each device"));
        }
        if id.is_empty() || id.len() > 256 || version.len() > 128 {
            return Err(bad("invalid plugin ID or version"));
        }
        if !known_platform(for_platform) {
            return Err(bad(format!("unknown platform {for_platform}")));
        }
        if for_platform == platform() {
            return Err(bad("this device's build is the one it loads; add builds for other platforms"));
        }
        let build = PathBuf::from(path);
        let sym = fs::symlink_metadata(&build);
        if build.extension().is_none_or(|e| e != "clap") || !build.exists() || sym.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(bad(format!("not a CLAP build: {path}")));
        }
        if sym.is_ok_and(|m| m.file_type().is_dir()) {
            check_no_symlinks(&build)?;
        }
        let existing = stored_identity_full(&store_folder(format, id, version)?);
        let mut name = if existing.id == id && !existing.name.is_empty() { existing.name } else { id.to_owned() };
        for &node_id in self.nodes.keys() {
            if let Some(node) = self.graph.node(node_id) {
                if let Some(found) = node.host.descriptor(|d| {
                    (d.id.as_bytes() == id.as_bytes() && d.version.as_bytes() == version.as_bytes() && !d.name.is_empty())
                        .then(|| d.name.to_string_lossy().into_owned())
                }) {
                    name = found;
                }
            }
        }
        let digest = oscairn_package::write::bundle_digest(&build).map_err(|e| e.to_string())?;
        let sigs = build_signatures(&build, format, id, version, for_platform, &digest);
        store_build(format, id, version, &name, for_platform, &build, &sigs)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    struct Home(PathBuf);
    impl Drop for Home {
        fn drop(&mut self) {
            crate::files::TEST_DATA_HOME.set(None);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // A host names its build by its canonical path: on Windows with the \\?\ prefix, elsewhere another path than the
    // store's when the data folder is reached through a link.
    #[test]
    fn the_open_performances_build_is_found_in_the_store_by_its_real_path() {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return;
        };
        let home = Home(std::env::temp_dir().join(format!("oscairn-store-real-path-{}", std::process::id())));
        let _ = fs::remove_dir_all(&home.0);
        let data = home.0.join("data");
        fs::create_dir_all(home.0.join("real")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.0.join("real"), &data).unwrap();
        #[cfg(not(unix))]
        fs::create_dir_all(&data).unwrap();
        crate::files::TEST_DATA_HOME.set(Some(data));

        let mut session = Session::new(48_000.0, 256).unwrap();
        let probe = session.add("probe", &synth, "").unwrap();
        let (id, version) = session
            .graph
            .node(probe)
            .unwrap()
            .host
            .descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned()));
        store_build("clap", &id, &version, "Synth", &platform(), Path::new(&synth), &[]).unwrap();
        let partial = store_folder("clap", &id, &version).unwrap().join(format!(".{}.partial", platform()));
        assert!(!crate::files::versions::flushed(&partial).is_empty(), "on the drive before it is put in place (#862)");
        assert!(!session.installed_plugins().unwrap()[0].open, "played from elsewhere, the store's build is not open");

        let stored = stored_builds("clap", &id, &version).unwrap()[&platform()].clone();
        session.add("stored", &stored.to_string_lossy(), &id).unwrap();
        let listed = session.installed_plugins().unwrap();
        assert!(listed[0].open, "the store says its build is open");
        assert!(listed[0].kept_by.iter().any(|k| k.kind == "open"), "and is kept for it");
        let refused = session.remove_plugin("clap", &id, &version, "").unwrap_err();
        assert!(refused.contains("the open Performance plays"), "{refused}");
        assert!(stored.exists(), "nothing removed");
    }
}

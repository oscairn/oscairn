// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slice 6 of RFC 0049 stage 4 section 6: `library.export` and `library.exportLibrary`
//! (`Session::exportLibraryItem`, `Session::exportLibrary`, `Session::stageItem`,
//! `Session::exportArchive` in `core/control/src/performance.cpp`).

use super::packages_read::asset_library_version;
use super::performance::{assets_root, bad, pick_item, saved_item_dependencies, sha256_file, AssetRef};
use super::{samples, LockEntry, PartSource, Session};
use crate::files::{data_home, info, item_types, library, setlist, signing, write_atomically};
use crate::json::{self, Value};
use oscairn_package::rules::{known_platform, platform, plugin_folder_name};
use oscairn_package::{write as pkg_write, Manifest};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_DOCUMENT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SETLIST_BYTES: u64 = 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 64u64 << 20;

/// Optional signing instructions for an export (`Control::ExportSigning`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportSigning {
    pub key: String,
    pub items: bool,
    pub archive: bool,
}

#[derive(Clone, Debug, Default)]
struct PackageItem {
    kind: String,
    id: String,
    name: String,
    path: String,
    signatures: Vec<signing::Signature>,
}

#[derive(Clone, Debug, Default)]
struct Package {
    id: String,
    name: String,
    items: Vec<PackageItem>,
}

struct RemoveDir(PathBuf);

impl Drop for RemoveDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn quote(s: &str) -> Result<String, String> {
    if s.len() > 4096 || s.as_bytes().contains(&0) {
        return Err(bad("invalid string"));
    }
    Ok(json::quote(s))
}

fn text(v: Option<&Value>) -> Result<String, String> {
    let Some(Value::String(s)) = v else { return Err(bad("expected string")) };
    if s.len() > 4096 || s.as_bytes().contains(&0) {
        return Err(bad("invalid string"));
    }
    Ok(s.clone())
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value, String> {
    if !matches!(v, Value::Object(_)) {
        return Err(bad("expected object"));
    }
    v.member(key).ok_or_else(|| bad(format!("missing field {key}")))
}

fn fields(v: &Value, allowed: &[&str]) -> Result<(), String> {
    let Value::Object(members) = v else { return Err(bad("expected object")) };
    for (i, (k, _)) in members.iter().enumerate() {
        if members.iter().take(i).any(|(seen, _)| seen == k) || !allowed.contains(&k.as_str()) {
            return Err(bad("unknown or duplicate field"));
        }
    }
    Ok(())
}

fn array(v: Option<&Value>, limit: usize) -> Result<&[Value], String> {
    let Some(Value::Array(items)) = v else { return Err(bad("expected array")) };
    if items.len() > limit {
        return Err(bad("too many entries"));
    }
    Ok(items)
}

fn boolean(v: Option<&Value>) -> Result<bool, String> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(bad("expected boolean")),
    }
}

fn node_list(doc: &Value) -> Result<&[Value], String> {
    match doc.member("nodes") {
        Some(v) => array(Some(v), 256),
        None => Ok(&[]),
    }
}

fn read_lock(doc: &Value) -> Result<Vec<LockEntry>, String> {
    let lock = field(doc, "lock")?;
    fields(lock, &["plugins"])?;
    let mut out = Vec::new();
    for e in array(Some(field(lock, "plugins")?), 4096)? {
        fields(e, &["format", "id", "version", "platform", "sha256"])?;
        let l = LockEntry {
            format: text(Some(field(e, "format")?))?,
            id: text(Some(field(e, "id")?))?,
            version: text(Some(field(e, "version")?))?,
            platform: text(Some(field(e, "platform")?))?,
            sha256: text(Some(field(e, "sha256")?))?,
        };
        if (l.format != "clap" && l.format != "lv2") || l.id.is_empty() || l.platform.is_empty() || l.sha256.len() != 64 {
            return Err(bad("invalid lock entry"));
        }
        out.push(l);
    }
    Ok(out)
}

fn generic_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn lexically_normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `bundleName` in `performance.cpp`: a build's own filename, never its parent directory.
pub(super) fn bundle_name(path: &str) -> String {
    let p = lexically_normal(Path::new(path));
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `withBuildNames` in `performance.cpp`: rewrites each node's `pathHint` to its build's filename alone.
pub(super) fn with_build_names(mut body: String) -> Result<String, String> {
    let Some(doc) = json::parse(body.as_bytes()) else { return Ok(body) };
    for node in node_list(&doc)? {
        let Some(Value::String(hint)) = node.member("plugin").and_then(|p| p.member("pathHint")) else { continue };
        let from = format!(r#""pathHint":{}"#, quote(hint)?);
        let to = format!(r#""pathHint":{}"#, quote(&bundle_name(hint))?);
        if from != to {
            body = body.replace(&from, &to);
        }
    }
    Ok(body)
}

fn type_of<'a>(types: &'a [item_types::ItemType], kind: &str) -> Result<&'a item_types::ItemType, String> {
    item_types::item_type(types, kind).filter(|t| t.indexed()).ok_or_else(|| bad(format!("no item type {kind} in the library")))
}

fn copy_entry(from: &Path, to: &Path, overwrite: bool) -> Result<(), String> {
    let meta = fs::symlink_metadata(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("cannot copy symbolic link {}", from.display()));
    }
    if meta.is_file() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        if !overwrite && to.exists() {
            return Ok(());
        }
        fs::copy(from, to).map_err(|e| format!("{}: {e}", to.display()))?;
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
        for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
            copy_entry(&entry.path(), &to.join(entry.file_name()), overwrite)?;
        }
    }
    Ok(())
}

fn signing_key(name: &str) -> Result<signing::Key, String> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('.')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        return Err("a key's name is letters, digits, '.', '-' and '_', at most 64, not starting with '.'".to_owned());
    }
    let file = data_home()?.join("Keys").join(format!("{name}.key"));
    signing::load_key(&file)
}

fn hex_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(super) fn content_ref(path: &str) -> Option<(&str, &str)> {
    let (handler, id) = path.split_once(':')?;
    ((handler == "sample" || handler == "waveform") && hex_id(id)).then_some((handler, id))
}

pub(super) fn assets_of(manifest: &Path) -> Result<Vec<AssetRef>, String> {
    let bytes = info::read_bounded(manifest, MAX_DOCUMENT_BYTES)?;
    let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", manifest.display())))?;
    let mut out = Vec::new();
    for node in node_list(&doc)? {
        if let Some(list) = node.member("assets") {
            for a in array(Some(list), 65536)? {
                let library = text(Some(field(a, "library")?))?;
                let path = text(Some(field(a, "path")?))?;
                let sha256 = text(Some(field(a, "sha256")?))?;
                if let Some(opt) = a.member("optional") {
                    let _ = boolean(Some(opt))?;
                }
                out.push(AssetRef { library, path, sha256 });
            }
        }
    }
    Ok(out)
}

// --- Asset store resolution helpers (matching core/plugin-host/src/assets.cpp) ---

struct StoredAssetLibrary {
    id: String,
    name: String,
    path: String,
}

struct AssetIndexEntry {
    sha256: String,
}

fn plain_asset(s: &str) -> bool {
    !s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | 0))
}

fn plain_library_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && !id.contains('/') && !id.contains('\\') && plain_asset(id)
}

pub(super) fn check_relative_asset_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > 1024 || !plain_asset(path) || path.starts_with('/') || path.contains('\\') {
        return Err(format!("invalid asset path: {path}"));
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("invalid asset path: {path}"));
        }
    }
    Ok(())
}

fn load_asset_libraries(root: &Path) -> BTreeMap<String, StoredAssetLibrary> {
    let mut out = BTreeMap::new();
    let Ok(bytes) = fs::read(root.join("libraries.tsv")) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n') {
        let mut parts = line.splitn(4, '\t');
        let (Some(id), Some(_fp), Some(path), Some(name)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        if name.is_empty() {
            continue;
        }
        out.insert(id.to_owned(), StoredAssetLibrary { id: id.to_owned(), name: name.to_owned(), path: path.to_owned() });
    }
    out
}

fn load_asset_index(root: &Path, id: &str) -> BTreeMap<String, AssetIndexEntry> {
    let mut out = BTreeMap::new();
    if !plain_library_id(id) {
        return out;
    }
    let Ok(bytes) = fs::read(root.join("index").join(format!("{id}.tsv"))) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n') {
        let mut parts = line.splitn(4, '\t');
        let (Some(_size), Some(_mod), Some(sha256), Some(path)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        if path.is_empty() {
            continue;
        }
        out.insert(path.to_owned(), AssetIndexEntry { sha256: sha256.to_owned() });
    }
    out
}

fn asset_library_licenses(root: &Path, id: &str) -> Option<PathBuf> {
    if !plain_library_id(id) {
        return None;
    }
    let licenses = root.parent()?.join("AssetLibraries").join(id).join(".licenses");
    licenses.exists().then_some(licenses)
}

fn weakly_canonical(path: &Path) -> Option<PathBuf> {
    if let Ok(c) = fs::canonicalize(path) {
        return Some(c);
    }
    let mut cur = path;
    let mut tail = Vec::new();
    while !cur.exists() {
        tail.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?;
    }
    let mut out = fs::canonicalize(cur).ok()?;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    Some(out)
}

fn locate_asset_library(root: &Path, directory: &Path) -> Option<String> {
    let target = weakly_canonical(directory)?;
    for lib in load_asset_libraries(root).values() {
        let Some(base) = weakly_canonical(Path::new(&lib.path)) else { continue };
        if target.starts_with(&base) {
            return Some(lib.id.clone());
        }
    }
    None
}

pub(super) fn resolve_asset(root: &Path, r: &mut AssetRef) -> Result<PathBuf, String> {
    check_relative_asset_path(&r.path)?;
    let libraries = load_asset_libraries(root);
    let found = libraries.get(&r.library);
    if let Some(lib) = found {
        if let Some(base) = weakly_canonical(Path::new(&lib.path)) {
            if let Ok(file) = fs::canonicalize(base.join(&r.path)) {
                if !file.starts_with(&base) {
                    return Err(format!("{} is outside library {}", r.path, lib.name));
                }
                if !file.is_file() {
                    return Err(format!("{} is not a file", r.path));
                }
                let hash = sha256_file(&base.join(&r.path))?;
                if r.sha256.is_empty() || r.sha256 == hash {
                    r.sha256 = hash;
                    return Ok(file);
                }
            }
        }
    }
    if !r.sha256.is_empty() {
        for (id, lib) in &libraries {
            for (path, entry) in load_asset_index(root, id) {
                if entry.sha256 != r.sha256 {
                    continue;
                }
                let file = Path::new(&lib.path).join(&path);
                if file.is_file() && sha256_file(&file).is_ok_and(|h| h == r.sha256) {
                    return Ok(file);
                }
            }
        }
    }
    let Some(lib) = found else {
        return Err(format!("{} not found: library {} is not registered", r.path, r.library));
    };
    if Path::new(&lib.path).join(&r.path).exists() {
        return Err(format!("{} changed since it was saved (library {})", r.path, lib.name));
    }
    Err(format!("{} not found in library {} ({})", r.path, lib.name, lib.path.replace('\\', "/")))
}

/// A sample or waveform by its id into its type's folder of the export as <id><extension>, each once: a sample as a one-record
/// pack, a waveform with every sample it names, and its type with it (performance.cpp's stageContent).
fn stage_content(root: &Path, stage: &Path, types: &[item_types::ItemType], handler: &str, id: &str, copied: &mut BTreeSet<String>) -> Result<(), String> {
    let t = item_types::handler_type(types, handler).ok_or_else(|| bad(format!("no type here keeps {handler}s, so {handler} {id} cannot go")))?;
    let ext = t.extensions.first().ok_or_else(|| bad(format!("no extension for {handler} type")))?;
    let name = format!("{}/{id}{ext}", t.folder);
    if !copied.insert(name.clone()) {
        return Ok(());
    }
    if !t.owner.is_empty() {
        let file = Path::new("Types").join(&t.owner).join(format!("{}.json", t.id));
        copy_entry(&data_home()?.join(&file), &stage.join(&file), false)?;
    }
    let to = stage.join(name);
    if handler == "sample" {
        let folder = stage.join(&t.folder);
        fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        return samples::export_sample(root, id, &to);
    }
    let (file, named) = samples::installed_waveform(root, id)?;
    copy_entry(&file, &to, true)?;
    named.iter().try_for_each(|sample| stage_content(root, stage, types, "sample", sample, copied))
}

// --- Plugin store & recorded packages helpers (matching performance.cpp) ---

fn store_folder(format: &str, id: &str, version: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("Plugins").join(format).join(plugin_folder_name(id, version)))
}

fn stored_builds(format: &str, id: &str, version: &str) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut out = BTreeMap::new();
    let folder = store_folder(format, id, version)?;
    let Ok(dir) = fs::read_dir(&folder) else { return Ok(out) };
    let ext = if format == "lv2" { "lv2" } else { "clap" };
    for entry in dir.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || !known_platform(&name) {
            continue;
        }
        if let Ok(inner) = fs::read_dir(&path) {
            for b in inner.flatten() {
                let bp = b.path();
                if bp.extension().is_some_and(|e| e == ext) {
                    out.insert(name, bp);
                    break;
                }
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
struct StoredIdentity {
    id: String,
    name: String,
    license: String,
}

fn stored_identity(folder: &Path) -> StoredIdentity {
    let Ok(bytes) = info::read_bounded(&folder.join("plugin.json"), 64 * 1024) else { return StoredIdentity::default() };
    let Some(doc) = json::parse(&bytes) else { return StoredIdentity::default() };
    let parse = || -> Result<StoredIdentity, String> {
        let _format = text(Some(field(&doc, "format")?))?;
        let id = text(Some(field(&doc, "id")?))?;
        let _version = text(Some(field(&doc, "version")?))?;
        let name = text(Some(field(&doc, "name")?))?;
        let license = text(Some(field(&doc, "license")?))?;
        Ok(StoredIdentity { id, name, license })
    };
    parse().unwrap_or_default()
}

fn stored_name(format: &str, id: &str, version: &str) -> Result<String, String> {
    let p = stored_identity(&store_folder(format, id, version)?);
    Ok(if p.id == id && !p.name.is_empty() { p.name } else { id.to_owned() })
}

fn build_signatures(
    build: &Path,
    format: &str,
    id: &str,
    version: &str,
    for_platform: &str,
    digest: &str,
    notes: &mut Vec<String>,
) -> Vec<signing::Signature> {
    let mut out = Vec::new();
    let message = signing::build_message(format, id, version, for_platform, digest);
    let sig_path = PathBuf::from(format!("{}.sig", build.display()));
    let leaf = build.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match signing::read_signatures(&sig_path) {
        Ok(list) => {
            for s in list {
                if signing::verify(&s, &message) {
                    out.push(s);
                } else {
                    notes.push(format!("a signature beside {leaf} is not over this build; it was left out"));
                }
            }
        }
        Err(e) => notes.push(e),
    }
    out
}

/// `copyleft` in `core/control/src/package.cpp`.
fn copyleft(license: &str) -> bool {
    license.split([' ', '(', ')']).any(|w| w.starts_with("GPL-") || w.starts_with("LGPL-") || w.starts_with("AGPL-"))
}

fn and_of(terms: &BTreeSet<String>) -> String {
    let mut out = String::new();
    for l in terms {
        if !out.is_empty() {
            out.push_str(" AND ");
        }
        if l.contains(' ') {
            out.push('(');
            out.push_str(l);
            out.push(')');
        } else {
            out.push_str(l);
        }
    }
    out
}

fn source_of(folder: &Path) -> (String, String) {
    let file = folder.join("source.json");
    if !file.exists() {
        return (String::new(), String::new());
    }
    let Ok(bytes) = info::read_bounded(&file, 8192) else { return (String::new(), String::new()) };
    let Some(doc) = json::parse(&bytes) else { return (String::new(), String::new()) };
    let parse = || -> Result<(String, String), String> { Ok((text(Some(field(&doc, "url")?))?, text(Some(field(&doc, "revision")?))?)) };
    parse().unwrap_or_default()
}

struct RecordedPart {
    kind: String,
    role: String,
    id: String,
    version: String,
    name: String,
    listing: String,
}

struct RecordedPackage {
    id: String,
    version: String,
    kind: String,
    repository: String,
    name: String,
    plugins: Vec<(String, String, String)>,
    parts: Vec<RecordedPart>,
}

fn read_recorded() -> Vec<RecordedPackage> {
    let Ok(file) = data_home().map(|h| h.join("packages.json")) else { return Vec::new() };
    if !file.exists() {
        return Vec::new();
    }
    let Ok(bytes) = info::read_bounded(&file, 16 * 1024 * 1024) else { return Vec::new() };
    let Some(doc) = json::parse(&bytes) else { return Vec::new() };
    let parse = || -> Result<Vec<RecordedPackage>, String> {
        let mut out = Vec::new();
        for r in array(Some(field(&doc, "packages")?), 100_000)? {
            let id = text(Some(field(r, "id")?))?;
            let version = text(Some(field(r, "version")?))?;
            let kind = text(Some(field(r, "kind")?))?;
            let repository = text(Some(field(r, "repository")?))?;
            let name = match r.member("name") {
                Some(v) => text(Some(v))?,
                None => String::new(),
            };
            let mut plugins = Vec::new();
            for p in array(Some(field(r, "plugins")?), 4096)? {
                plugins.push((
                    text(Some(field(p, "format")?))?,
                    text(Some(field(p, "id")?))?,
                    text(Some(field(p, "version")?))?,
                ));
            }
            let mut parts = Vec::new();
            if let Some(pv) = r.member("parts") {
                for q in array(Some(pv), 4096)? {
                    parts.push(RecordedPart {
                        kind: text(Some(field(q, "kind")?))?,
                        role: text(Some(field(q, "role")?))?,
                        id: text(Some(field(q, "id")?))?,
                        version: text(Some(field(q, "version")?))?,
                        name: text(Some(field(q, "name")?))?,
                        listing: text(Some(field(q, "listing")?))?,
                    });
                }
            }
            out.push(RecordedPackage { id, version, kind, repository, name, plugins, parts });
        }
        Ok(out)
    };
    parse().unwrap_or_default()
}

fn recorded_present(r: &RecordedPackage, libraries: &[library::InstalledLibrary], assets: &Path, data: &Path) -> bool {
    if r.kind == "package" {
        let mut content = !r.plugins.is_empty();
        for q in &r.parts {
            if q.kind == "library" {
                content = true;
                if libraries.iter().any(|l| l.id == q.id) {
                    return true;
                }
            }
        }
        for q in &r.parts {
            if q.kind == "app" {
                content = true;
                if data.join("Apps").join(format!("{}@{}", q.id, q.version)).join("installed.json").exists() {
                    return true;
                }
            }
        }
        for (f, i, v) in &r.plugins {
            if Session::stored_plugin(f, i, v).is_some() {
                return true;
            }
        }
        return !content && r.parts.iter().any(|q| q.kind == "assets" && !asset_library_version(assets, &q.id).is_empty());
    }
    if r.kind == "library" {
        return libraries.iter().any(|l| l.id == r.id);
    }
    if r.kind == "asset" {
        return asset_library_version(assets, &r.id) == r.version;
    }
    r.plugins.iter().any(|(f, i, v)| Session::stored_plugin(f, i, v).is_some())
}

fn packages_holding(
    format: &str,
    id: &str,
    version: &str,
    libraries: &[library::InstalledLibrary],
    assets: &Path,
    data: &Path,
) -> Vec<RecordedPackage> {
    read_recorded()
        .into_iter()
        .filter(|r| {
            // An export installed here holds builds too, but it is no plugin's source: its own library part has its ID.
            !r.parts.iter().any(|q| q.kind == "library" && q.id == r.id)
                && (r.kind == "package" || r.kind == "plugin")
                && recorded_present(r, libraries, assets, data)
                && r.plugins.iter().any(|(f, i, v)| f == format && i == id && v == version)
        })
        .collect()
}

/// UTC `YYYY.MM.DD.HHMMSSmmm`, matching `performance.cpp:829-836`.
fn utc_release() -> String {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}.{m:02}.{d:02}.{hour:02}{min:02}{sec:02}{millis:03}")
}

fn signatures_json(list: &[signing::Signature]) -> String {
    let items: Vec<String> = list.iter().map(signing::json).collect();
    format!("[{}]", items.join(","))
}

fn items_json(list: &[PackageItem]) -> Result<String, String> {
    let mut out = Vec::with_capacity(list.len());
    for i in list {
        out.push(format!(
            r#"{{"kind":{},"id":{},"name":{},"path":{},"signatures":{}}}"#,
            quote(&i.kind)?,
            quote(&i.id)?,
            quote(&i.name)?,
            quote(&i.path)?,
            signatures_json(&i.signatures)
        ));
    }
    Ok(out.join(","))
}

fn library_id_from_title(title: &str) -> String {
    let mut id = String::new();
    for b in title.bytes() {
        if id.len() >= 64 {
            break;
        }
        if b.is_ascii_alphanumeric() || b == b'.' || b == b'_' {
            id.push(b as char);
        } else {
            id.push('-');
        }
    }
    let trimmed = id.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).trim_end_matches('.');
    if trimmed.is_empty() { "library".to_owned() } else { trimmed.to_owned() }
}

struct BuildEntry {
    format: String,
    id: String,
    version: String,
    name: String,
    signatures: Vec<signing::Signature>,
}

struct StagedBuild {
    dir: PathBuf,
    leaf: String,
    plugins: Vec<BuildEntry>,
}

impl Session {
    /// `Session::exportPerformance`: exports the currently open Performance (without modifying its in-memory info) as a format 4 `.olib`.
    pub fn export_performance(&mut self, file: &str, edited_sounds: bool, sign: &ExportSigning) -> Result<Vec<String>, String> {
        self.export_performance_with_pin(file, edited_sounds, sign, false)
    }

    /// `export_performance` with optional `pin_plugin_versions` (`maxVersion == version`, #1037).
    pub fn export_performance_with_pin(&mut self, file: &str, edited_sounds: bool, sign: &ExportSigning, pin_plugin_versions: bool) -> Result<Vec<String>, String> {
        self.export_archive(file, edited_sounds, true, sign, pin_plugin_versions, |session, stage, package| {
            let name = if session.performance.info.name.is_empty() {
                Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                session.performance.info.name.clone()
            };
            let leaf = session
                .library()?
                .new_folder(&name, "performance")?
                .file_name()
                .ok_or_else(|| bad("invalid performance folder name"))?
                .to_os_string();
            let folder = PathBuf::from("Performances").join(leaf);
            fs::create_dir_all(stage.join("Performances")).map_err(|e| format!("{}: {e}", stage.display()))?;
            let target = stage.join(&folder);
            let (saved, _) = session.write_document(&target.to_string_lossy(), session.performance.info.clone())?;
            package.id = saved.id.clone();
            package.name = saved.name.clone();
            package.items.push(PackageItem {
                kind: "performance".to_owned(),
                id: saved.id,
                name: saved.name,
                path: generic_string(&folder),
                signatures: Vec::new(),
            });
            Ok(session.parts().iter().map(|p| p.from.clone()).collect())
        })
    }

    /// `parts.exportSound` (RFC 0048, "Export this Sound"): the part as a one-Sound `.olib`, its state as it plays now,
    /// without saving it to the library. A part from a library Sound goes as that Sound (its ID, name and tags), so an
    /// import where it came from is the same item, not a copy. `samples` false leaves the samples out and names their
    /// packages as dependencies instead.
    pub fn export_part_as_sound(&mut self, part_id: u32, file: &str, samples: bool, sign: &ExportSigning) -> Result<Vec<String>, String> {
        self.export_part_as_sound_with_pin(part_id, file, samples, sign, false)
    }

    /// `export_part_as_sound` with optional `pin_plugin_versions` (`maxVersion == version`, #1037).
    pub fn export_part_as_sound_with_pin(&mut self, part_id: u32, file: &str, samples: bool, sign: &ExportSigning, pin_plugin_versions: bool) -> Result<Vec<String>, String> {
        let part = self.find_part(part_id)?.clone();
        let from = if part.from.sound.is_empty() { None } else { self.library()?.find(&part.from.sound).filter(|i| i.kind == "sound").cloned() };
        self.export_archive(file, false, samples, sign, pin_plugin_versions, |session, stage, package| {
            let mut info = match &from {
                Some(item) => {
                    let types = session.library()?.types.clone();
                    let mut info = super::performance::sounds::sound_info(Path::new(&item.path), &types)?;
                    info.revision = part.from.revision.clone();
                    info
                }
                None => super::PerformanceInfo::default(),
            };
            if info.name.is_empty() {
                info.name = if part.name.is_empty() { "Sound".to_owned() } else { part.name.clone() };
            }
            let leaf = session.library()?.new_folder(&info.name, "sound")?.file_name().ok_or_else(|| bad("invalid Sound folder name"))?.to_os_string();
            let folder = PathBuf::from("Sounds").join(leaf);
            fs::create_dir_all(stage.join("Sounds")).map_err(|e| format!("{}: {e}", stage.display()))?;
            let (saved, _, _) = session.write_document_inner(&stage.join(&folder).to_string_lossy(), info, Some(&part))?;
            package.id.clone_from(&saved.id);
            package.name.clone_from(&saved.name);
            package.items.push(PackageItem { kind: "sound".to_owned(), id: saved.id, name: saved.name, path: generic_string(&folder), signatures: Vec::new() });
            Ok(Vec::new())
        })
    }

    /// `Session::exportLibraryItem`: exports one library item (with its Sounds, assets, and plugin builds) as a format 4 `.olib`.
    pub fn export_library_item(&mut self, id: &str, file: &str, edited_sounds: bool, sign: &ExportSigning) -> Result<Vec<String>, String> {
        self.export_library_item_with_pin(id, file, edited_sounds, sign, false)
    }

    /// `export_library_item` with optional `pin_plugin_versions` (`maxVersion == version`, #1037).
    pub fn export_library_item_with_pin(&mut self, id: &str, file: &str, edited_sounds: bool, sign: &ExportSigning, pin_plugin_versions: bool) -> Result<Vec<String>, String> {
        let item = self.library()?.find(id).cloned().ok_or_else(|| bad("no such library item"))?;
        let mut staged = Vec::new();
        let mut notes = self.export_archive(file, edited_sounds, true, sign, pin_plugin_versions, |session, stage, package| {
            package.id = item.id.clone();
            package.name = item.name.clone();
            let mut from = Vec::new();
            session.stage_item(&item, stage, package, &mut from, &mut staged)?;
            Ok(from)
        })?;
        staged.append(&mut notes);
        Ok(staged)
    }

    /// `Session::exportLibrary`: exports all of the user's own items (except setlists) plus the requested setlists as a format 4 `.olib`.
    pub fn export_library(&mut self, file: &str, name: &str, setlists: &[String], sign: &ExportSigning) -> Result<Vec<String>, String> {
        self.export_library_with_pin(file, name, setlists, sign, false)
    }

    /// `export_library` with optional `pin_plugin_versions` (`maxVersion == version`, #1037).
    pub fn export_library_with_pin(&mut self, file: &str, name: &str, setlists: &[String], sign: &ExportSigning, pin_plugin_versions: bool) -> Result<Vec<String>, String> {
        {
            let lib = self.library()?;
            lib.rescan();
            for id in setlists {
                match lib.find(id) {
                    Some(s) if s.kind == "setlist" => {}
                    _ => return Err(bad(format!("no such setlist in the library: {id}"))),
                }
            }
        }
        let title = if name.is_empty() {
            Path::new(file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            name.to_owned()
        };
        let id = library_id_from_title(&title);
        let mut staged = Vec::new();
        let mut notes = self.export_archive(file, false, true, sign, pin_plugin_versions, |session, stage, package| {
            package.id = id.clone();
            package.name = title.clone();
            let mut from = Vec::new();
            let items = session.library()?.items().to_vec();
            for item in &items {
                if item.library.is_empty() && !item.in_place && item.kind != "setlist" {
                    session.stage_item(item, stage, package, &mut from, &mut staged)?;
                }
            }
            for s in setlists {
                if let Some(item) = session.library()?.find(s).cloned() {
                    session.stage_item(&item, stage, package, &mut from, &mut staged)?;
                }
            }
            Ok(from)
        })?;
        staged.append(&mut notes);
        Ok(staged)
    }

    fn stage_item(
        &mut self,
        item: &library::LibraryItem,
        stage: &Path,
        package: &mut Package,
        from: &mut Vec<PartSource>,
        notes: &mut Vec<String>,
    ) -> Result<(), String> {
        if package.items.iter().any(|i| i.id == item.id) {
            return Ok(());
        }
        if item.in_place {
            return Err(bad(format!("an item indexed in place is a file of your own, not packed: {}", item.name)));
        }
        let types = self.library()?.types.clone();
        let t = type_of(&types, &item.kind)?.clone();
        if !t.owner.is_empty() {
            let dest = stage.join("Types").join(&t.owner).join(format!("{}.json", t.id));
            if !dest.exists() {
                let src = data_home()?.join("Types").join(&t.owner).join(format!("{}.json", t.id));
                copy_entry(&src, &dest, true)?;
            }
        }
        let item_path = Path::new(&item.path);
        let name_os = item_path.file_name().ok_or_else(|| bad(format!("invalid item path: {}", item.path)))?;
        let name_path = Path::new(name_os);
        let mut folder = PathBuf::from(&t.folder).join(name_os);
        let mut n = 2u32;
        while stage.join(&folder).exists() {
            let stem = name_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = name_path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            folder = PathBuf::from(&t.folder).join(format!("{stem} {n}{ext}"));
            n += 1;
        }
        let staged_path = stage.join(&folder);
        copy_entry(item_path, &staged_path, true)?;
        package.items.push(PackageItem {
            kind: item.kind.clone(),
            id: item.id.clone(),
            name: item.name.clone(),
            path: generic_string(&folder),
            signatures: Vec::new(),
        });
        if item.kind == "performance" {
            let bytes = info::read_bounded(&staged_path.join(&t.document), MAX_DOCUMENT_BYTES)?;
            let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", item.path)))?;
            for part in array(Some(field(&doc, "parts")?), 1024)? {
                if let Some(f @ Value::Object(_)) = part.member("from") {
                    from.push(PartSource {
                        sound: text(Some(field(f, "sound")?))?,
                        revision: text(Some(field(f, "revision")?))?,
                        name: text(Some(field(f, "name")?))?,
                        modified: boolean(Some(field(f, "modified")?))?,
                    });
                }
            }
        }
        if item.kind == "setlist" {
            let bytes = info::read_bounded(&staged_path.join(&t.document), MAX_SETLIST_BYTES)?;
            let mut sl = setlist::read_setlist(&bytes, &types)?;
            let mut placeholders = false;
            for page in &mut sl.pages {
                for slot_opt in &mut page.slots {
                    let Some(slot) = slot_opt.as_mut() else { continue };
                    if slot.id.is_empty() {
                        continue;
                    }
                    let perf = self.library()?.find(&slot.id).filter(|p| p.kind == "performance").cloned();
                    if let Some(p) = perf {
                        self.stage_item(&p, stage, package, from, notes)?;
                        continue;
                    }
                    let perf_name = if slot.name.is_empty() { "A Performance" } else { &slot.name };
                    let sl_name = if item.name.is_empty() { "the setlist" } else { &item.name };
                    notes.push(format!("{perf_name} in {sl_name} is not in the library: it goes as a placeholder"));
                    slot.id.clear();
                    if slot.name.is_empty() {
                        slot.name = "Untitled".to_owned();
                    }
                    placeholders = true;
                }
            }
            if placeholders {
                let _ = setlist::write_setlist(&staged_path, sl, &types)?;
            }
        }
        Ok(())
    }

    fn export_archive<F>(&mut self, file: &str, edited_sounds: bool, samples: bool, sign: &ExportSigning, pin_plugin_versions: bool, mut write: F) -> Result<Vec<String>, String>
    where
        F: FnMut(&mut Self, &Path, &mut Package) -> Result<Vec<PartSource>, String>,
    {
        let mut notes = Vec::new();
        let archive = Path::new(file);
        if file.is_empty()
            || file.as_bytes().contains(&0)
            || file.ends_with('/')
            || (cfg!(windows) && file.ends_with('\\'))
            || archive.file_name().is_none()
            || archive.exists()
        {
            return Err(bad("the export file has no name or exists already"));
        }
        let key = if sign.items || sign.archive { Some(signing_key(&sign.key)?) } else { None };
        let stage_dir = library::staging_folder("export")?;
        let _stage_guard = RemoveDir(stage_dir.clone());
        let stage = stage_dir.as_path();
        let mut package = Package::default();
        let from = write(self, stage, &mut package)?;
        let (types, installed_libraries, libraries_dir) = {
            let lib = self.library()?;
            (lib.types.clone(), lib.installed(), lib.libraries().to_path_buf())
        };
        let mut manifests = Vec::new();
        for i in &package.items {
            let doc = &type_of(&types, &i.kind)?.document;
            manifests.push(stage.join(&i.path).join(doc));
        }
        let mut sounds: BTreeSet<String> = package.items.iter().map(|i| i.id.clone()).collect();
        for f in &from {
            if f.sound.is_empty() || (f.modified && !edited_sounds) || sounds.contains(&f.sound) {
                continue;
            }
            let Some(item) = self.library()?.find(&f.sound).filter(|i| i.kind == "sound" && i.revision == f.revision).cloned() else { continue };
            sounds.insert(item.id.clone());
            let leaf = Path::new(&item.path).file_name().ok_or_else(|| bad(format!("invalid sound path: {}", item.path)))?;
            let to = PathBuf::from("Sounds").join(leaf);
            copy_entry(Path::new(&item.path), &stage.join(&to), true)?;
            manifests.push(stage.join(&to).join("sound.json"));
            package.items.push(PackageItem { kind: "sound".to_owned(), id: item.id, name: item.name, path: generic_string(&to), signatures: Vec::new() });
        }
        let assets = assets_root()?;
        let data = data_home()?;
        let mut copied = BTreeSet::new();
        let mut licensed = BTreeSet::new();
        let (mut sample_packages, mut said_samples) = (BTreeMap::new(), BTreeSet::new());
        for m in &manifests {
            for mut r in assets_of(m)? {
                if r.library.is_empty() && r.path.split_once(':').is_some_and(|(t, _)| t.contains('.')) {
                    continue; // a model item reference (RFC 0052): the items it names go below
                }
                if !samples {
                    // Export without samples (RFC 0048): a size choice only. The asset library goes as a dependency to fetch on import.
                    let mut holder = r.library.clone();
                    if asset_library_version(&assets, &holder).is_empty() && content_ref(&r.path).is_none() {
                        if let Some(h) = resolve_asset(&assets, &mut r).ok().as_deref().and_then(Path::parent).and_then(|p| locate_asset_library(&assets, p)) {
                            holder = h;
                        }
                    }
                    let version = asset_library_version(&assets, &holder);
                    if version.is_empty() {
                        if said_samples.insert(r.path.clone()) {
                            notes.push(format!("{} is in no installed package: without samples, it is not carried", r.path));
                        }
                    } else {
                        sample_packages.insert(holder, version);
                    }
                    continue;
                }
                if let Some((handler, id)) = content_ref(&r.path) {
                    stage_content(&assets, stage, &types, handler, id, &mut copied)?;
                    continue;
                }
                let source = resolve_asset(&assets, &mut r)?;
                if asset_library_version(&assets, &r.library).is_empty() {
                    if let Some(holder) = source.parent().and_then(|p| locate_asset_library(&assets, p)) {
                        if !asset_library_version(&assets, &holder).is_empty() {
                            r.library = holder;
                        }
                    }
                }
                if !asset_library_version(&assets, &r.library).is_empty() {
                    licensed.insert(r.library.clone());
                }
                if !copied.insert(r.sha256.clone()) {
                    continue;
                }
                let prefix = r.sha256.get(..16).unwrap_or(&r.sha256);
                let leaf = source.file_name().ok_or_else(|| bad(format!("invalid asset path: {}", source.display())))?;
                let to = stage.join("Assets").join(prefix).join(leaf);
                copy_entry(&source, &to, true)?;
            }
        }
        for lib_id in &licensed {
            if let Some(lic_from) = asset_library_licenses(&assets, lib_id) {
                copy_entry(&lic_from, &stage.join("Licenses").join(lib_id), true)?;
            }
        }
        // The model items they name (RFC 0052, "Exports and imports"): each the one the load rule's steps 1 to 3 pick, whole,
        // with its type (stage_item) and the license texts its library was installed with. A step 3 pick goes and is said
        // changed; a step 4 entry is said missing and the export goes on.
        // shortcut: an installed library keeps no license expression or source, so its texts go without a source; add once installs keep them.
        {
            let all = self.library()?.all_items().to_vec();
            let mut named = BTreeSet::new();
            for m in manifests.clone() {
                let bytes = info::read_bounded(&m, MAX_DOCUMENT_BYTES)?;
                let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", m.display())))?;
                for d in saved_item_dependencies(&doc)? {
                    if !named.insert(d.clone()) {
                        continue;
                    }
                    let type_name = item_types::item_type(&types, &d.kind).filter(|t| !t.name.is_empty()).map_or_else(|| d.kind.clone(), |t| t.name.clone());
                    let Some((step, pick)) = pick_item(&d, &types, &all) else {
                        notes.push(format!("{type_name} '{}' is not here: it was left out", d.id));
                        continue;
                    };
                    if step == 3 {
                        notes.push(format!("{type_name} '{}' has changed since it was saved; this device's goes", pick.name));
                    }
                    let mut none = Vec::new();
                    self.stage_item(&pick, stage, &mut package, &mut none, &mut notes)?;
                    let texts = libraries_dir.join(&pick.library).join("Licenses");
                    let to = stage.join("Licenses").join(&pick.library);
                    if !pick.library.is_empty() && fs::symlink_metadata(&texts).is_ok_and(|m| m.file_type().is_dir()) && !to.exists() {
                        copy_entry(&texts, &to, true)?;
                    }
                }
            }
        }
        let parts_dir = library::staging_folder("export")?;
        let _parts_guard = RemoveDir(parts_dir.clone());
        let parts = parts_dir.as_path();
        let mut builds: BTreeMap<(String, String), StagedBuild> = BTreeMap::new();
        let mut plugins: Vec<(String, String, String, String)> = Vec::new();
        let mut bundled = BTreeSet::new();
        let mut said = BTreeSet::new();
        let this_platform = platform();
        for m in &manifests {
            let bytes = info::read_bounded(m, MAX_DOCUMENT_BYTES)?;
            let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", m.display())))?;
            for node in node_list(&doc)? {
                let plugin = field(node, "plugin")?;
                let format = text(Some(field(plugin, "format")?))?;
                let id = text(Some(field(plugin, "id")?))?;
                let version = text(Some(field(plugin, "version")?))?;
                let name = if version.is_empty() { id.clone() } else { format!("{id} {version}") };
                if !bundled.insert(format!("{format} {name}")) {
                    continue;
                }
                if format != "clap" {
                    if said.insert(name.clone()) {
                        notes.push(format!("{name} was left out: LV2 plugins are installed on each device, not carried in archives"));
                    }
                    continue;
                }
                let locked = read_lock(&doc)?
                    .into_iter()
                    .rfind(|l| l.format == format && l.id == id && l.version == version && l.platform == this_platform)
                    .map(|l| l.sha256)
                    .unwrap_or_default();
                let mut here = stored_builds(&format, &id, &version)?;
                let hint = text(Some(field(plugin, "pathHint")?))?;
                if !locked.is_empty() {
                    if let Some(build) = self.saved_build(&hint) {
                        if build.exists() && pkg_write::bundle_digest(&build).is_ok_and(|d| d == locked) {
                            here.insert(this_platform.clone(), build);
                        }
                    }
                }
                let mut plugin_name = stored_name(&format, &id, &version)?;
                for &node_id in self.nodes.keys() {
                    if let Some(n) = self.graph.node(node_id) {
                        let matched = n.host.descriptor(|d| {
                            let d_id = d.id.to_string_lossy();
                            let d_ver = d.version.to_string_lossy();
                            let d_name = d.name.to_string_lossy();
                            (d_id == id && d_ver == version && !d_name.is_empty()).then(|| d_name.into_owned())
                        });
                        if let Some(dn) = matched {
                            plugin_name = dn;
                        }
                    }
                }
                if here.is_empty() {
                    if said.insert(name.clone()) {
                        notes.push(format!("{name} was left out: it is not here"));
                    }
                    continue;
                }
                plugins.push((format.clone(), id.clone(), version.clone(), plugin_name.clone()));
                for (for_platform, from_path) in here {
                    let digest = pkg_write::bundle_digest(&from_path).map_err(|e| e.to_string())?;
                    if let Some(((other_platform, _), _)) = builds.iter().find(|((fp, d), _)| d == &digest && fp != &for_platform) {
                        notes.push(format!(
                            "{plugin_name} {version} ({for_platform}) was left out: it is the same as its {other_platform} build, and a package holds one copy"
                        ));
                        continue;
                    }
                    let next_index = builds.len() + 1;
                    let entry = builds.entry((for_platform.clone(), digest.clone())).or_insert_with(|| StagedBuild {
                        dir: PathBuf::new(),
                        leaf: String::new(),
                        plugins: Vec::new(),
                    });
                    if entry.dir.as_os_str().is_empty() {
                        entry.dir = parts.join(format!("build-{next_index}"));
                        entry.leaf = from_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        copy_entry(&from_path, &entry.dir.join(&entry.leaf), true)?;
                        // Preserve Layouts/ beside the build bundle (issue #753).
                        if let Some(parent) = from_path.parent() {
                            let layouts = parent.join("Layouts");
                            if fs::symlink_metadata(&layouts).is_ok_and(|m| m.file_type().is_dir()) {
                                copy_entry(&layouts, &entry.dir.join("Layouts"), true)?;
                            }
                        }
                    }
                    let sigs = build_signatures(&from_path, &format, &id, &version, &for_platform, &digest, &mut notes);
                    entry.plugins.push(BuildEntry { format: format.clone(), id: id.clone(), version: version.clone(), name: plugin_name.clone(), signatures: sigs });
                }
            }
        }
        for m in &manifests {
            let bytes = info::read_bounded(m, MAX_DOCUMENT_BYTES)?;
            let body = String::from_utf8_lossy(&bytes).into_owned();
            let named = with_build_names(body.clone())?;
            if named != body {
                write_atomically(m, &named)?;
            }
        }
        if sign.items {
            if let Some(k) = key.as_ref() {
                for i in &mut package.items {
                    let doc = &type_of(&types, &i.kind)?.document;
                    let hash = info::content_hash_file(&stage.join(&i.path).join(doc))?;
                    i.signatures.push(k.sign(&signing::item_message(&hash)));
                }
            }
        }
        let mut part_json: Vec<String> = Vec::new();
        let mut folders: Vec<PathBuf> = Vec::new();
        let placeholder = |count: usize| {
            let n = (count + 1).to_string();
            let pad = "0".repeat(64usize.saturating_sub(n.len()));
            format!(r#""listing":{{"sha256":"{pad}{n}","size":1}},"installed":1"#)
        };
        let release = utc_release();
        if stage.join("Licenses").exists() {
            fs::create_dir_all(parts).map_err(|e| format!("{}: {e}", parts.display()))?;
            fs::rename(stage.join("Licenses"), parts.join("licenses")).map_err(|e| format!("{}: {e}", parts.join("licenses").display()))?;
        }
        part_json.push(format!(
            r#"{{"kind":"library","role":"required","id":{},"version":{},"name":{},{},"items":[{}]}}"#,
            quote(&package.id)?,
            quote(&release)?,
            quote(&package.name)?,
            placeholder(part_json.len()),
            items_json(&package.items)?
        ));
        folders.push(stage.to_path_buf());
        for ((for_platform, digest), b) in &builds {
            let mut terms = BTreeSet::new();
            let mut sources = BTreeSet::new();
            for x in &b.plugins {
                let folder = store_folder(&x.format, &x.id, &x.version)?;
                let lic = stored_identity(&folder).license;
                terms.insert(if lic.is_empty() { "NOASSERTION".to_owned() } else { lic });
                let s = source_of(&folder);
                if !s.0.is_empty() {
                    sources.insert(s);
                }
                let lic_dir = folder.join("Licenses");
                if lic_dir.is_dir() {
                    copy_entry(&lic_dir, &parts.join("licenses").join(&x.id), true)?;
                }
            }
            let license = and_of(&terms);
            if copyleft(&license) && sources.len() != 1 {
                let front = b.plugins.first().map(|x| x.name.as_str()).unwrap_or_default();
                let why = if sources.len() > 1 {
                    " has builds from two sources in one part".to_owned()
                } else {
                    format!(" is under {license} and has no source")
                };
                return Err(format!("{front}{why}; an export carries each copyleft build with its source"));
            }
            let source_field = match sources.iter().next() {
                Some((url, rev)) if !url.is_empty() => format!(r#","source":{{"url":{},"revision":{}}}"#, quote(url)?, quote(rev)?),
                _ => String::new(),
            };
            let mut list = Vec::new();
            for x in &b.plugins {
                list.push(format!(
                    r#"{{"format":{},"id":{},"version":{},"path":{},"sha256":{},"signatures":{}}}"#,
                    quote(&x.format)?,
                    quote(&x.id)?,
                    quote(&x.version)?,
                    quote(&b.leaf)?,
                    quote(digest)?,
                    signatures_json(&x.signatures)
                ));
            }
            part_json.push(format!(
                r#"{{"kind":"build","role":"required","platform":{},"license":{}{source_field},{},"builds":[{}]}}"#,
                quote(for_platform)?,
                quote(&license)?,
                placeholder(part_json.len()),
                list.join(",")
            ));
            folders.push(b.dir.clone());
        }
        let mut dependencies = Vec::new();
        let mut seen_sources = BTreeSet::new();
        let mut carried = BTreeSet::new();
        for (format, id, version, _) in &plugins {
            for source in packages_holding(format, id, version, &installed_libraries, &assets, &data) {
                if !seen_sources.insert(source.id.clone()) {
                    continue;
                }
                let max_field = if pin_plugin_versions && oscairn_package::rules::semver(&source.version) {
                    format!(r#","maxVersion":{}"#, quote(&source.version)?)
                } else {
                    String::new()
                };
                let repo_field = if source.repository.starts_with("https://") {
                    format!(r#","repository":{}"#, quote(&source.repository)?)
                } else {
                    String::new()
                };
                dependencies.push(format!(r#"{{"id":{},"version":{}{max_field}{repo_field}}}"#, quote(&source.id)?, quote(&source.version)?));
                for q in &source.parts {
                    if q.kind != "library" || q.role != "required" || !carried.insert(q.id.clone()) {
                        continue;
                    }
                    let to = parts.join(format!("library-{}", carried.len()));
                    let mut missing = if q.listing.is_empty() || !plain_library_id(&q.id) || !oscairn_package::is_sha256(&q.listing) {
                        "its listing is not kept here".to_owned()
                    } else {
                        String::new()
                    };
                    let mut held = Vec::new();
                    if missing.is_empty() {
                        let attempt = (|| -> Result<(), String> {
                            let bytes = info::read_bounded(&data.join("Parts").join(format!("{}.json", q.listing)), 64u64 << 20)?;
                            let doc = json::parse(&bytes).ok_or_else(|| "invalid part listing JSON".to_owned())?;
                            for f in array(Some(field(&doc, "files")?), 1usize << 20)? {
                                let rel = text(Some(field(f, "path")?))?;
                                let sha = text(Some(field(f, "sha256")?))?;
                                if !oscairn_package::rules::safe_path(&rel) {
                                    missing = format!("{rel} is not here as published");
                                    break;
                                }
                                let out = to.join(&rel);
                                let mut here = vec![libraries_dir.join(&q.id).join(&rel), data.join(&rel)];
                                // An installed item type's file is named by its type's ID, whatever name the package gave it (RFC 0023).
                                if rel.starts_with("Types/") {
                                    let beside = data.join(&rel).parent().and_then(|dir| fs::read_dir(dir).ok());
                                    here.extend(beside.into_iter().flatten().flatten().map(|e| e.path()));
                                }
                                for candidate in here {
                                    if !out.exists() && candidate.is_file() && sha256_file(&candidate).is_ok_and(|h| h == sha) {
                                        copy_entry(&candidate, &out, true)?;
                                    }
                                }
                                // A sample or waveform kept by its handler is in the device's store, not a file there.
                                for handler in ["sample", "waveform"] {
                                    let Some(t) = item_types::handler_type(&types, handler) else { continue };
                                    let Some(ext) = t.extensions.first() else { continue };
                                    let content = rel.strip_prefix(&format!("{}/", t.folder)).and_then(|r| r.strip_suffix(ext.as_str()));
                                    let Some(content) = content.filter(|_| !out.exists()) else { continue };
                                    if let Some(parent) = out.parent() {
                                        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                                    }
                                    let _ = if handler == "sample" {
                                        samples::export_sample(&assets, content, &out)
                                    } else {
                                        samples::installed_waveform(&assets, content).and_then(|(file, _)| copy_entry(&file, &out, true))
                                    };
                                    if out.exists() && !sha256_file(&out).is_ok_and(|h| h == sha) {
                                        let _ = fs::remove_file(&out);
                                    }
                                }
                                if !out.exists() {
                                    missing = format!("{rel} is not here as published");
                                    break;
                                }
                            }
                            if missing.is_empty() {
                                let installed = info::read_bounded(&libraries_dir.join(&q.id).join("library.json"), MAX_MANIFEST_BYTES)?;
                                let lib = json::parse(&installed).ok_or_else(|| "invalid installed library.json".to_owned())?;
                                for i in array(Some(field(&lib, "items")?), 1usize << 20)? {
                                    let mut sigs = Vec::new();
                                    for s in array(Some(field(i, "signatures")?), 64)? {
                                        sigs.push(signing::Signature {
                                            key: text(Some(field(s, "key")?))?,
                                            signature: text(Some(field(s, "signature")?))?,
                                        });
                                    }
                                    held.push(PackageItem {
                                        kind: text(Some(field(i, "kind")?))?,
                                        id: text(Some(field(i, "id")?))?,
                                        name: text(Some(field(i, "name")?))?,
                                        path: text(Some(field(i, "path")?))?,
                                        signatures: sigs,
                                    });
                                }
                            }
                            Ok(())
                        })();
                        if let Err(e) = attempt {
                            missing = e;
                        }
                    }
                    if !missing.is_empty() {
                        let _ = fs::remove_dir_all(&to);
                        notes.push(format!("{} ({}) was left out: {missing}; it comes with {} from its repository", q.name, q.id, source.name));
                        continue;
                    }
                    part_json.push(format!(
                        r#"{{"kind":"library","role":"required","id":{},"version":{},"name":{},{},"items":[{}]}}"#,
                        quote(&q.id)?,
                        quote(&q.version)?,
                        quote(&q.name)?,
                        placeholder(part_json.len()),
                        items_json(&held)?
                    ));
                    folders.push(to);
                }
            }
        }
        for (id, version) in &sample_packages {
            if seen_sources.insert(id.clone()) {
                dependencies.push(format!(r#"{{"id":{},"version":{}}}"#, quote(id)?, quote(version)?));
            }
        }
        let mut plugin_json = Vec::new();
        for (format, id, version, name) in &plugins {
            let folder = store_folder(format, id, version)?;
            let mut needs = Vec::new();
            if let Ok(tsv) = fs::read_to_string(folder.join("assets.tsv")) {
                for line in tsv.lines() {
                    if let Some((a_id, a_ver)) = line.split_once('\t') {
                        needs.push(format!(r#"{{"id":{},"version":{}}}"#, quote(a_id)?, quote(a_ver)?));
                    }
                }
            }
            let assets_field = if needs.is_empty() { String::new() } else { format!(r#","assets":[{}]"#, needs.join(",")) };
            plugin_json.push(format!(
                r#"{{"format":{},"id":{},"version":{},"name":{}{assets_field}}}"#,
                quote(format)?,
                quote(id)?,
                quote(version)?,
                quote(name)?
            ));
        }
        let mut licenses = BTreeSet::new();
        let mut sources_seen = BTreeSet::new();
        for (format, id, version, _) in &plugins {
            let folder = store_folder(format, id, version)?;
            let lic = stored_identity(&folder).license;
            licenses.insert(if lic.is_empty() { "NOASSERTION".to_owned() } else { lic });
            let lic_dir = folder.join("Licenses");
            if lic_dir.is_dir() {
                copy_entry(&lic_dir, &parts.join("licenses").join(id), false)?;
            }
            let src_file = folder.join("source.json");
            if src_file.exists() {
                if let Ok(bytes) = info::read_bounded(&src_file, 8192) {
                    sources_seen.insert(String::from_utf8_lossy(&bytes).into_owned());
                }
            }
        }
        if parts.join("licenses").exists() && !part_json.iter().any(|j| j.contains(r#""kind":"licenses""#)) {
            part_json.push(format!(r#"{{"kind":"licenses","role":"required",{}}}"#, placeholder(part_json.len())));
            folders.push(parts.join("licenses"));
        }
        let license = and_of(&licenses);
        let mut source_field = String::new();
        if sources_seen.len() == 1 {
            if let Some(raw) = sources_seen.iter().next() {
                if let Some(doc) = json::parse(raw.as_bytes()) {
                    if let (Ok(url), Ok(rev)) = (field(&doc, "url").and_then(|v| text(Some(v))), field(&doc, "revision").and_then(|v| text(Some(v)))) {
                        source_field = format!(r#","source":{{"url":{},"revision":{}}}"#, quote(&url)?, quote(&rev)?);
                    }
                }
            }
        }
        let license_field = if license.is_empty() { String::new() } else { format!(r#","license":{}"#, quote(&license)?) };
        let deps_field = if dependencies.is_empty() {
            String::new()
        } else {
            format!(r#","dependencies":{{"packages":[{}]}}"#, dependencies.join(","))
        };
        let manifest_text = format!(
            r#"{{"format":"oscairn.package","version":4,"id":{},"name":{},"release":{}{license_field}{source_field}{deps_field},"plugins":[{}],"parts":[{}]}}"#,
            quote(&package.id)?,
            quote(&package.name)?,
            quote(&release)?,
            plugin_json.join(","),
            part_json.join(",")
        );
        let wrap_pkg = |e: oscairn_package::Error| {
            let why = e.to_string();
            if why.starts_with("not a usable") { why } else { format!("not a usable Oscairn package: {why}") }
        };
        let parsed = Manifest::parse(manifest_text.as_bytes()).map_err(wrap_pkg)?;
        pkg_write::write(archive, &parsed, &folders, if sign.archive { key.as_ref() } else { None }).map_err(wrap_pkg)?;
        Ok(notes)
    }
}

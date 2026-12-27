// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slice 4 of RFC 0049 stage 4 section 6: library.save, library.load, packages.installed,
//! packages.removal (performance.cpp, packages.cpp).

use super::performance::{self, AssetRef, Origin};
use super::{RemovalWarning, Session};
use crate::files::item_types;
use crate::files::library::{InstalledLibrary, Library};
use crate::files::packages::{self, Lists, Withdrawal};
use crate::files::repository;
use crate::files::{build_inside, data_home, real_folder, write_atomically};
use crate::json::{self, quote, Value};
use oscairn_package::rules::{known_platform, platform, plugin_folder_name};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The release string (CMakeLists.txt's OSCAIRN_RELEASE), passed by CMake via `OSCAIRN_RELEASE`.
pub(super) const OSCAIRN_RELEASE: &str = match option_env!("OSCAIRN_RELEASE") {
    Some(v) => v,
    None => "0.1.0-alpha.1",
};

/// One part of an installed format 4 package (`Control::PackagePartInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackagePartInfo {
    pub kind: String,
    pub role: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub platform: String,
    pub items: u32,
    pub size: u64,
    pub installed: u64,
    pub here: bool,
    pub status: String,
}

/// An installed package (`Control::InstalledPackage`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstalledPackage {
    pub id: String,
    pub version: String,
    pub kind: String,
    pub repository: String,
    pub sha256: String,
    pub signers: Vec<String>,
    pub other_build: bool,
    pub withdrawn: Withdrawal,
    pub dependency: bool,
    pub name: String,
    pub parts: Vec<PackagePartInfo>,
}

/// A package summary with its disk size (`Control::PackagePart`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackagePart {
    pub id: String,
    pub version: String,
    pub kind: String,
    pub name: String,
    pub bytes: u64,
}

/// Something that depends on an installed package (`Control::PackageDependent`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageDependent {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub items: u32,
    pub examples: Vec<String>,
}

/// What removing an installed package means (`Control::PackageRemoval`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageRemoval {
    pub package: PackagePart,
    pub dependents: Vec<PackageDependent>,
    pub unused: Vec<PackagePart>,
    pub warnings: Vec<RemovalWarning>,
}

/// One package in `packages.preinstalled` (`Control::PreinstalledPackage`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreinstalledPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    pub state: String,
    pub error: String,
}

/// Preinstall status (`Control::Preinstall`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preinstall {
    pub state: String,
    pub release: String,
    pub error: String,
    pub job: u64,
    pub packages: Vec<PreinstalledPackage>,
}

pub(super) type PluginKey = (String, String, String);

#[derive(Clone, Debug)]
pub(super) struct Recorded {
    pub(super) package: InstalledPackage,
    pub(super) plugins: Vec<PluginKey>,
    pub(super) needs: Vec<(String, String)>,
    pub(super) listings: Vec<String>,
    pub(super) optional: Vec<String>,
    pub(super) grants: Vec<Vec<String>>,
    pub(super) part_builds: Vec<Vec<PluginKey>>,
}

pub(super) static RECORDED_MUTEX: Mutex<()> = Mutex::new(());

pub(super) fn bad(why: impl AsRef<str>) -> String {
    format!("Performance: {}", why.as_ref())
}

/// Open the library index at `data_home()`.
// shortcut: once `Session` caches `library: Option<Library>` (PR #756), reuse it instead of opening per call.
pub(super) fn open_library() -> Result<Library, String> {
    Library::new(Path::new(""), item_types::built_in(), "")
}

/// `state_files::read`: a regular file read up to `limit` bytes.
pub(super) fn read_bounded(file: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(file).map_err(|_| format!("cannot read {}", file.display()))?;
    if !meta.is_file() {
        return Err(format!("cannot read {}", file.display()));
    }
    if meta.len() > limit {
        return Err(format!("{} is too large", file.display()));
    }
    let mut f = File::open(file).map_err(|_| format!("cannot read {}", file.display()))?;
    let mut out = Vec::new();
    let read = f.by_ref().take(limit.saturating_add(1)).read_to_end(&mut out).map_err(|_| format!("cannot read {}", file.display()))?;
    if (read as u64) > limit {
        return Err(format!("{} is too large", file.display()));
    }
    Ok(out)
}

fn text(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) if s.len() <= 4096 && !s.contains('\0') => Ok(s.clone()),
        Some(Value::String(_)) => Err(bad("invalid string")),
        _ => Err(bad("expected string")),
    }
}

fn field<'a>(v: Option<&'a Value>, key: &str) -> Result<&'a Value, String> {
    match v {
        Some(Value::Object(_)) => v.and_then(|o| o.member(key)).ok_or_else(|| bad(format!("missing field {key}"))),
        _ => Err(bad("expected object")),
    }
}

fn array(v: Option<&Value>, limit: usize) -> Result<&[Value], String> {
    match v {
        Some(Value::Array(a)) if a.len() <= limit => Ok(a),
        Some(Value::Array(_)) => Err(bad("too many entries")),
        _ => Err(bad("expected array")),
    }
}

fn number(v: Option<&Value>) -> Result<f64, String> {
    match v {
        Some(Value::Number(s)) => {
            let n: f64 = s.parse().map_err(|_| bad("invalid number"))?;
            if !n.is_finite() {
                return Err(bad("invalid number"));
            }
            Ok(n)
        }
        _ => Err(bad("expected number")),
    }
}

fn boolean(v: Option<&Value>) -> Result<bool, String> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(bad("expected boolean")),
    }
}

fn integer(v: Option<&Value>) -> Result<u32, String> {
    let n = number(v)?;
    if n < 0.0 || n > f64::from(u32::MAX) || n != n.floor() {
        return Err(bad("invalid integer"));
    }
    Ok(n as u32)
}

pub(super) fn store_folder(format: &str, id: &str, version: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("Plugins").join(format).join(plugin_folder_name(id, version)))
}

pub(super) fn stored_builds(format: &str, id: &str, version: &str) -> Result<BTreeMap<String, PathBuf>, String> {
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

pub(super) fn stored_plugin(format: &str, id: &str, version: &str) -> Result<Option<PathBuf>, String> {
    let mut builds = stored_builds(format, id, version)?;
    Ok(builds.remove(&platform()))
}

pub(super) struct StoredIdentity {
    pub(super) format: String,
    pub(super) id: String,
    pub(super) version: String,
    pub(super) name: String,
}

pub(super) fn stored_identity(folder: &Path) -> StoredIdentity {
    let empty = || StoredIdentity { format: String::new(), id: String::new(), version: String::new(), name: String::new() };
    let Ok(bytes) = read_bounded(&folder.join("plugin.json"), 64 * 1024) else { return empty() };
    let Some(doc) = json::parse(&bytes) else { return empty() };
    let parse = || -> Result<StoredIdentity, String> {
        let format = text(Some(field(Some(&doc), "format")?))?;
        let id = text(Some(field(Some(&doc), "id")?))?;
        let version = text(Some(field(Some(&doc), "version")?))?;
        let name = text(Some(field(Some(&doc), "name")?))?;
        let _license = text(Some(field(Some(&doc), "license")?))?;
        if let Some(Value::String(_)) = doc.member("opensStateFrom") {
            let _ = text(Some(field(Some(&doc), "claimKey")?))?;
        }
        Ok(StoredIdentity { format, id, version, name })
    };
    parse().unwrap_or_else(|_| empty())
}

fn stored_name(format: &str, id: &str, version: &str) -> Result<String, String> {
    let p = stored_identity(&store_folder(format, id, version)?);
    if p.id == id && !p.name.is_empty() {
        Ok(p.name)
    } else {
        Ok(id.to_owned())
    }
}

pub(super) fn app_folder(id: &str, version: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("Apps").join(format!("{id}@{version}")))
}

/// Parsed `installed.json` for an installed app version (`performance.cpp`'s `appRecord`).
pub(super) struct AppRecord {
    pub(super) listing: String,
    pub(super) name: String,
    /// The key that signed it; empty when it was installed unsigned.
    pub(super) key: String,
    pub(super) installed: u64,
    /// When the person confirmed what it may do (Unix time); 0 when they never did.
    pub(super) confirmed: u64,
    pub(super) status: String,
    pub(super) permissions: Vec<String>,
}

/// `appRecord(id, version)` (`performance.cpp`): `None` when absent, invalid, or unreadable.
pub(super) fn app_record(id: &str, version: &str) -> Option<AppRecord> {
    let parse = || -> Result<AppRecord, String> {
        let bytes = read_bounded(&app_folder(id, version)?.join("installed.json"), 64 * 1024)?;
        let doc = json::parse(&bytes).ok_or_else(|| "invalid JSON".to_owned())?;
        let listing = text(Some(field(Some(&doc), "listing")?))?;
        let name = text(Some(field(Some(&doc), "name")?))?;
        let installed_num = number(Some(field(Some(&doc), "installed")?))?;
        if !(0.0..=9_007_199_254_740_992.0).contains(&installed_num) || installed_num.floor() != installed_num {
            return Err("invalid installed timestamp".to_owned());
        }
        let installed = installed_num as u64;
        let key = text(Some(field(Some(&doc), "key")?))?;
        let mut status = String::new();
        if let Some(s) = doc.member("status") {
            let v = text(Some(s))?;
            if matches!(v.as_str(), "trusted" | "unknown" | "unsigned") {
                status = v;
            }
        }
        let mut permissions = Vec::new();
        for k in array(Some(field(Some(&doc), "permissions")?), 64)? {
            permissions.push(text(Some(k))?);
        }
        let confirmed = if let Some(c) = doc.member("confirmed") { number(Some(c))? as u64 } else { 0 };
        Ok(AppRecord { listing, name, key, installed, confirmed, status, permissions })
    };
    parse().ok()
}

/// `appRecord(id, version).status` (`performance.cpp`): `"trusted"`, `"unknown"`, or `"unsigned"`,
/// empty when absent, invalid, or the record is unreadable.
fn app_record_status(id: &str, version: &str) -> String {
    app_record(id, version).map(|r| r.status).unwrap_or_default()
}

pub(super) fn same_version(a: &str, b: &str) -> bool {
    !repository::older(a, b) && !repository::older(b, a)
}

pub(super) fn app_versions(id: &str, all: bool) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let prefix = format!("{id}@");
    let Ok(dir) = fs::read_dir(data_home()?.join("Apps")) else { return Ok(out) };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if let Some(ver) = name.strip_prefix(&prefix) {
            if !ver.is_empty() && path.is_dir() && (all || path.join("installed.json").exists()) {
                out.push(ver.to_owned());
            }
        }
    }
    out.sort_by(|a, b| {
        if repository::older(a, b) {
            std::cmp::Ordering::Less
        } else if repository::older(b, a) {
            std::cmp::Ordering::Greater
        } else if same_version(a, b) {
            a.cmp(b)
        } else {
            std::cmp::Ordering::Equal
        }
    });
    Ok(out)
}

#[cfg(unix)]
fn set_owner_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o200);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_owner_writable(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
}

/// `appWritable(root, true)`: never follows symlinks.
pub(super) fn make_tree_writable(root: &Path) {
    let Ok(meta) = fs::symlink_metadata(root) else { return };
    if meta.file_type().is_symlink() {
        return;
    }
    set_owner_writable(root);
    if !meta.is_dir() {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            set_owner_writable(&p);
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
}

/// `removeApp`: move out of sight, make writable, remove.
pub(super) fn remove_app(folder: &Path) {
    if fs::symlink_metadata(folder).is_err() {
        return;
    }
    let Some(parent) = folder.parent() else { return };
    let Some(fname) = folder.file_name().and_then(|n| n.to_str()) else { return };
    let gone = parent.join(format!(".{fname}.removing"));
    if fs::symlink_metadata(&gone).is_ok() {
        make_tree_writable(&gone);
        let _ = fs::remove_dir_all(&gone);
    }
    let target = if fs::rename(folder, &gone).is_ok() { gone.as_path() } else { folder };
    make_tree_writable(target);
    if fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = fs::remove_file(target);
    } else {
        let _ = fs::remove_dir_all(target);
    }
}

pub(super) fn recorded_file() -> Result<PathBuf, String> {
    Ok(data_home()?.join("packages.json"))
}

pub(super) fn read_recorded() -> Result<(Vec<Recorded>, bool), String> {
    let file = recorded_file()?;
    if !file.exists() {
        return Ok((Vec::new(), true));
    }
    let parse = || -> Result<Vec<Recorded>, String> {
        let bytes = read_bounded(&file, 16 * 1024 * 1024)?;
        let doc = json::parse(&bytes).ok_or_else(|| "invalid JSON".to_owned())?;
        let mut out = Vec::new();
        for r in array(Some(field(Some(&doc), "packages")?), 100_000)? {
            let mut pkg = InstalledPackage {
                id: text(Some(field(Some(r), "id")?))?,
                version: text(Some(field(Some(r), "version")?))?,
                kind: text(Some(field(Some(r), "kind")?))?,
                repository: text(Some(field(Some(r), "repository")?))?,
                ..InstalledPackage::default()
            };
            let mut plugins = Vec::new();
            for p in array(Some(field(Some(r), "plugins")?), 4096)? {
                plugins.push((
                    text(Some(field(Some(p), "format")?))?,
                    text(Some(field(Some(p), "id")?))?,
                    text(Some(field(Some(p), "version")?))?,
                ));
            }
            if let Some(v) = r.member("sha256") {
                pkg.sha256 = text(Some(v))?;
            }
            if let Some(v) = r.member("signers") {
                for k in array(Some(v), 64)? {
                    pkg.signers.push(text(Some(k))?);
                }
            }
            pkg.other_build = r.member("otherBuild").is_some() && boolean(r.member("otherBuild"))?;
            let mut needs = Vec::new();
            if let Some(v) = r.member("needs") {
                for n in array(Some(v), 512)? {
                    needs.push((text(Some(field(Some(n), "id")?))?, text(Some(field(Some(n), "version")?))?));
                }
            }
            if let Some(v) = r.member("name") {
                pkg.name = text(Some(v))?;
            }
            let mut listings = Vec::new();
            let mut grants = Vec::new();
            let mut part_builds = Vec::new();
            if let Some(v) = r.member("parts") {
                for q in array(Some(v), 4096)? {
                    let items = if let Some(iv) = q.member("items") { integer(Some(iv))? } else { 0 };
                    let installed = if let Some(iv) = q.member("installed") { number(Some(iv))? as u64 } else { 0 };
                    pkg.parts.push(PackagePartInfo {
                        kind: text(Some(field(Some(q), "kind")?))?,
                        role: text(Some(field(Some(q), "role")?))?,
                        id: text(Some(field(Some(q), "id")?))?,
                        version: text(Some(field(Some(q), "version")?))?,
                        name: text(Some(field(Some(q), "name")?))?,
                        platform: text(Some(field(Some(q), "platform")?))?,
                        items,
                        size: 0,
                        installed,
                        here: true,
                        status: String::new(),
                    });
                    listings.push(text(Some(field(Some(q), "listing")?))?);
                    let mut granted = Vec::new();
                    if let Some(gv) = q.member("permissions") {
                        for g in array(Some(gv), 64)? {
                            granted.push(text(Some(g))?);
                        }
                    }
                    grants.push(granted);
                    let mut builds = Vec::new();
                    if let Some(bv) = q.member("builds") {
                        for b in array(Some(bv), 64)? {
                            builds.push((
                                text(Some(field(Some(b), "format")?))?,
                                text(Some(field(Some(b), "id")?))?,
                                text(Some(field(Some(b), "version")?))?,
                            ));
                        }
                    }
                    part_builds.push(builds);
                }
            }
            let mut optional = Vec::new();
            if let Some(ov) = r.member("optional") {
                for o in array(Some(ov), 4096)? {
                    optional.push(text(Some(o))?);
                }
            }
            out.push(Recorded { package: pkg, plugins, needs, listings, optional, grants, part_builds });
        }
        Ok(out)
    };
    match parse() {
        Ok(all) => Ok((all, true)),
        Err(x) => {
            eprintln!("oscairn: {} unreadable ({x}); what it recorded is derived where it can be", file.display());
            Ok((Vec::new(), false))
        }
    }
}

pub(super) fn write_recorded(all: &[Recorded]) -> Result<(), String> {
    let mut out = String::new();
    for r in all {
        if !out.is_empty() {
            out.push(',');
        }
        let plugins: Vec<String> = r
            .plugins
            .iter()
            .map(|(f, i, v)| format!(r#"{{"format":{},"id":{},"version":{}}}"#, quote(f), quote(i), quote(v)))
            .collect();
        let signers: Vec<String> = r.package.signers.iter().map(|k| quote(k)).collect();
        let needs: Vec<String> = r.needs.iter().map(|(i, v)| format!(r#"{{"id":{},"version":{}}}"#, quote(i), quote(v))).collect();
        out += &format!(
            r#"{{"id":{},"version":{},"kind":{},"repository":{},"plugins":[{}],"sha256":{},"signers":[{}],"otherBuild":{},"needs":[{}],"name":{}"#,
            quote(&r.package.id),
            quote(&r.package.version),
            quote(&r.package.kind),
            quote(&r.package.repository),
            plugins.join(","),
            quote(&r.package.sha256),
            signers.join(","),
            if r.package.other_build { "true" } else { "false" },
            needs.join(","),
            quote(&r.package.name),
        );
        if r.package.kind == "package" {
            let mut parts = Vec::new();
            for (i, q) in r.package.parts.iter().enumerate() {
                let listing = r.listings.get(i).map(String::as_str).unwrap_or("");
                let mut part = format!(
                    r#"{{"kind":{},"role":{},"id":{},"version":{},"platform":{},"name":{},"items":{},"installed":{},"listing":{}"#,
                    quote(&q.kind),
                    quote(&q.role),
                    quote(&q.id),
                    quote(&q.version),
                    quote(&q.platform),
                    quote(&q.name),
                    q.items,
                    q.installed,
                    quote(listing),
                );
                if q.kind == "app" {
                    let g: Vec<String> = r.grants.get(i).into_iter().flatten().map(|x| quote(x)).collect();
                    part += &format!(r#","permissions":[{}]"#, g.join(","));
                }
                if q.kind == "build" {
                    let bs: Vec<String> = r
                        .part_builds
                        .get(i)
                        .into_iter()
                        .flatten()
                        .map(|(f, id, v)| format!(r#"{{"format":{},"id":{},"version":{}}}"#, quote(f), quote(id), quote(v)))
                        .collect();
                    part += &format!(r#","builds":[{}]"#, bs.join(","));
                }
                part.push('}');
                parts.push(part);
            }
            let optional: Vec<String> = r.optional.iter().map(|o| quote(o)).collect();
            out += &format!(r#","parts":[{}],"optional":[{}]"#, parts.join(","), optional.join(","));
        }
        out.push('}');
    }
    write_atomically(&recorded_file()?, &format!("{{\"format\":\"oscairn.packages\",\"version\":2,\"packages\":[{out}]}}\n"))
}

pub(super) fn forget_removed(libraries: &[InstalledLibrary]) -> Result<(), String> {
    let assets = data_home()?.join("assets");
    let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut all, _) = read_recorded()?;
    let before = all.len();
    let mut keep = Vec::with_capacity(before);
    for r in all.drain(..) {
        if present(&r, libraries, &assets)? {
            keep.push(r);
        }
    }
    if keep.len() != before {
        write_recorded(&keep)?;
    }
    Ok(())
}

/// `Session::settleApps`: sweep half-installed or `.removing` app versions when `packages.json` is valid.
pub(super) fn settle_apps() -> Result<(), String> {
    let ok = {
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !recorded_file()?.exists() {
            return Ok(());
        }
        read_recorded()?.1
    };
    if !ok {
        return Ok(());
    }
    let mut going = Vec::new();
    let Ok(dir) = fs::read_dir(data_home()?.join("Apps")) else { return Ok(()) };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let sweep = if name.starts_with('.') { name.ends_with(".removing") } else { !path.join("installed.json").exists() };
        if sweep {
            going.push(path);
        }
    }
    for f in going {
        remove_app(&f);
    }
    Ok(())
}

// --- Asset store read helpers (mirroring core/plugin-host/src/assets.cpp) ---

fn asset_libraries_dir(assets: &Path) -> PathBuf {
    assets.parent().map_or_else(|| PathBuf::from("AssetLibraries"), |p| p.join("AssetLibraries"))
}

pub(super) fn asset_library_version(assets: &Path, id: &str) -> String {
    let Ok(dir) = fs::read_dir(asset_libraries_dir(assets).join(id)) else { return String::new() };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && !name.starts_with('.') {
            return name;
        }
    }
    String::new()
}

pub(super) fn asset_library_root(assets: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || id.contains(['/', '\\', ':', '\0']) || id.starts_with('.') {
        return None;
    }
    let version = asset_library_version(assets, id);
    if version.is_empty() {
        return None;
    }
    Some(asset_libraries_dir(assets).join(id).join(version))
}

pub(super) fn asset_installed_libraries(assets: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(dir) = fs::read_dir(asset_libraries_dir(assets)) else { return out };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && !name.starts_with('.') && !asset_library_version(assets, &name).is_empty() {
            out.push(name);
        }
    }
    out.sort();
    out
}

fn asset_library_names(assets: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read(assets.join("libraries.tsv")) else { return out };
    for line in String::from_utf8_lossy(&text).split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut fields = line.splitn(4, '\t');
        if let (Some(id), Some(_fp), Some(_path), Some(name)) = (fields.next(), fields.next(), fields.next(), fields.next()) {
            out.insert(id.to_owned(), name.to_owned());
        }
    }
    out
}

fn asset_library_dependency(assets: &Path, id: &str) -> bool {
    let Ok(text) = fs::read(asset_libraries_dir(assets).join(id).join(".terms")) else { return false };
    let lossy = String::from_utf8_lossy(&text);
    let Some(line) = lossy.split('\n').next() else { return false };
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut fields = line.split('\t');
    let _license = fields.next();
    let mut dependency = false;
    for f in fields {
        dependency = f == "1";
    }
    dependency
}

fn asset_hashes(assets: &Path, id: &str) -> Vec<String> {
    let mut by_path = BTreeMap::new();
    let Ok(text) = fs::read(assets.join("index").join(format!("{id}.tsv"))) else { return Vec::new() };
    for line in String::from_utf8_lossy(&text).split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut fields = line.splitn(4, '\t');
        let (Some(size), Some(modified), Some(sha256), Some(path)) = (fields.next(), fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if size.trim().parse::<u64>().is_ok() && modified.trim().parse::<i64>().is_ok() {
            by_path.insert(path.to_owned(), sha256.to_owned());
        }
    }
    by_path.into_values().collect()
}

pub(super) fn asset_roots(assets: &Path) -> BTreeMap<PathBuf, Vec<AssetRef>> {
    let mut out: BTreeMap<PathBuf, Vec<AssetRef>> = BTreeMap::new();
    let Ok(text) = fs::read(assets.join("roots.tsv")) else { return out };
    for line in String::from_utf8_lossy(&text).split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut fields = line.splitn(4, '\t');
        let Some(folder) = fields.next().filter(|f| !f.is_empty()) else { continue };
        let refs = out.entry(PathBuf::from(performance::unescape(folder))).or_default();
        if let (Some(library), Some(sha256), Some(path)) = (fields.next(), fields.next(), fields.next()) {
            refs.push(AssetRef { library: library.to_owned(), sha256: sha256.to_owned(), path: path.to_owned() });
        }
    }
    out
}

pub(super) fn present(r: &Recorded, libraries: &[InstalledLibrary], assets: &Path) -> Result<bool, String> {
    if r.package.kind == "package" {
        let mut content = !r.plugins.is_empty();
        for q in &r.package.parts {
            if q.kind == "library" {
                content = true;
                if libraries.iter().any(|l| l.id == q.id) {
                    return Ok(true);
                }
            }
        }
        for q in &r.package.parts {
            if q.kind == "app" {
                content = true;
                if app_folder(&q.id, &q.version)?.join("installed.json").exists() {
                    return Ok(true);
                }
            }
        }
        for (f, i, v) in &r.plugins {
            if stored_plugin(f, i, v)?.is_some() {
                return Ok(true);
            }
        }
        return Ok(!content && r.package.parts.iter().any(|q| q.kind == "assets" && !asset_library_version(assets, &q.id).is_empty()));
    }
    if r.package.kind == "library" {
        return Ok(libraries.iter().any(|l| l.id == r.package.id));
    }
    if r.package.kind == "asset" {
        return Ok(asset_library_version(assets, &r.package.id) == r.package.version);
    }
    for (f, i, v) in &r.plugins {
        if stored_plugin(f, i, v)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn dir_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Ok(m) = entry.metadata() {
                    total = total.saturating_add(m.len());
                }
            } else if p.is_dir() && !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                stack.push(p);
            }
        }
    }
    total
}

fn node_list(doc: &Value) -> Result<&[Value], String> {
    match doc.member("nodes") {
        Some(n) => array(Some(n), 256),
        None => Ok(&[]),
    }
}

fn assets_of(manifest: &Path) -> Result<Vec<AssetRef>, String> {
    let bytes = read_bounded(manifest, 4 * 1024 * 1024)?;
    let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", manifest.display())))?;
    let mut out = Vec::new();
    for node in node_list(&doc)? {
        if node.member("assets").is_some() {
            for a in array(Some(field(Some(node), "assets")?), 65536)? {
                let library = text(Some(field(Some(a), "library")?))?;
                let path = text(Some(field(Some(a), "path")?))?;
                let sha256 = text(Some(field(Some(a), "sha256")?))?;
                if a.member("optional").is_some() {
                    let _ = boolean(Some(field(Some(a), "optional")?))?;
                }
                out.push(AssetRef { library, path, sha256 });
            }
        }
    }
    Ok(out)
}

fn plugins_of(document: &Path) -> Result<BTreeSet<PluginKey>, String> {
    let bytes = read_bounded(document, 4 * 1024 * 1024)?;
    let mut out = BTreeSet::new();
    if let Some(doc) = json::parse(&bytes) {
        for node in node_list(&doc)? {
            let plugin = field(Some(node), "plugin")?;
            out.insert((
                text(Some(field(Some(plugin), "format")?))?,
                text(Some(field(Some(plugin), "id")?))?,
                text(Some(field(Some(plugin), "version")?))?,
            ));
        }
    }
    Ok(out)
}

impl Session {
    /// `Session::savePerformanceToLibrary` (`library.save`).
    pub fn save_performance_to_library(&mut self, name: &str, mut as_new: bool) -> Result<String, String> {
        self.no_set_aside_playing()?;
        let mut l = open_library()?;
        // Save writes over the open library Performance; Save As New, or one not from the library or
        // from a locked library, makes a new one.
        if !self.performance.info.id.is_empty() && l.find(&self.performance.info.id).is_some_and(|open| !open.library.is_empty()) {
            as_new = true;
        }
        let mut info = self.performance.info.clone(); // the open Performance's changes only once it is saved
        if as_new {
            info.id.clear();
            info.revision.clear();
            info.origin = Origin::default();
        }
        if !name.is_empty() {
            info.name = name.to_owned();
        }
        let existing_path = if info.id.is_empty() { None } else { l.find(&info.id).map(|i| i.path.clone()) };
        let folder = match &existing_path {
            Some(path) => PathBuf::from(path),
            None => {
                let label = if info.name.is_empty() { "Performance" } else { &info.name };
                l.new_folder(label, "performance")?
            }
        };
        if let Some(parent) = folder.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        if existing_path.is_none() {
            info = self.write_document(&folder.to_string_lossy(), info)?.0;
        } else {
            // Saving refuses an existing folder, so save beside it and swap; the old one goes only once the new is in place.
            let parent = folder.parent().ok_or_else(|| bad("invalid library folder"))?;
            let fname = folder.file_name().ok_or_else(|| bad("invalid library folder"))?.to_string_lossy();
            let fresh = parent.join(format!(".{fname}.new"));
            let old = parent.join(format!(".{fname}.old"));
            if fs::symlink_metadata(&fresh).is_ok() {
                fs::remove_dir_all(&fresh).map_err(|e| e.to_string())?;
            }
            if fs::symlink_metadata(&old).is_ok() {
                fs::remove_dir_all(&old).map_err(|e| e.to_string())?;
            }
            info = self.write_document(&fresh.to_string_lossy(), info)?.0;
            crate::files::versions::replace_folder(&fresh, &folder, &old)?;
        }
        self.performance.info = info;
        self.mark_saved();
        l.rescan();
        l.used(&self.performance.info.id)?;
        self.library = None; // refresh cached Session::library() on next lookup
        self.item_listing.forget();
        self.remember(&folder);
        self.performance.open_root = Some(folder.to_string_lossy().into_owned());
        Ok(self.performance.info.id.clone())
    }

    /// `Session::loadPerformanceFromLibrary` (`library.load`).
    pub fn load_performance_from_library(&mut self, id: &str, fresh: bool) -> Result<(), String> {
        let path = self
            .library()?
            .find(id)
            .filter(|item| item.kind == "performance")
            .map(|item| item.path.clone())
            .ok_or_else(|| bad("no such Performance in the library"))?;
        self.load_performance(&path, fresh)?;
        self.library()?.used(id) // the listing library.query answers from
    }

    /// `Session::installedPackages` (`packages.installed`).
    pub fn installed_packages(&mut self) -> Result<Vec<InstalledPackage>, String> {
        settle_apps()?;
        let l = open_library()?;
        let libraries = l.installed();
        let assets = performance::assets_root()?;
        let mut out = Vec::new();
        let mut builds = Vec::new(); // each recorded one's plugin builds here
        {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for r in read_recorded()?.0 {
                if present(&r, &libraries, &assets)? {
                    let mut here = Vec::new();
                    for (f, i, v) in &r.plugins {
                        here.extend(stored_plugin(f, i, v)?);
                    }
                    builds.push(here);
                    let mut pkg = r.package;
                    // Recorded before records carried names: a plugin package's first plugin's.
                    if pkg.name.is_empty() && pkg.kind == "plugin" {
                        if let Some((f, i, v)) = r.plugins.first() {
                            pkg.name = stored_name(f, i, v)?;
                        }
                    }
                    out.push(pkg);
                }
            }
        }
        // Installed before installs were recorded: each asset library at its version, each locked library at a version unknown.
        let is_listed = |out: &[InstalledPackage], id: &str| out.iter().any(|p| p.id == id || p.parts.iter().any(|q| q.id == id));
        for id in asset_installed_libraries(&assets) {
            if !is_listed(&out, &id) {
                let version = asset_library_version(&assets, &id);
                out.push(InstalledPackage { id, version, kind: "asset".into(), ..InstalledPackage::default() });
            }
        }
        for lib in &libraries {
            if !is_listed(&out, &lib.id) {
                out.push(InstalledPackage { id: lib.id.clone(), kind: "library".into(), ..InstalledPackage::default() });
            }
        }
        let asset_names = asset_library_names(&assets);
        for p in &mut out {
            if p.kind == "asset" {
                p.dependency = asset_library_dependency(&assets, &p.id);
            }
            if !p.name.is_empty() {
                continue;
            }
            if p.kind == "library" {
                if let Some(lib) = libraries.iter().find(|x| x.id == p.id) {
                    p.name.clone_from(&lib.name);
                }
            } else if p.kind == "asset" {
                if let Some(name) = asset_names.get(&p.id) {
                    p.name.clone_from(name);
                }
            }
        }
        for p in &mut out {
            for q in &mut p.parts {
                if q.kind == "app" {
                    q.status = app_record_status(&q.id, &q.version);
                }
            }
        }
        self.mark_withdrawn(&mut out, &builds)?;
        Ok(out)
    }

    /// `Session::markWithdrawn`: each one's withdrawal, by the revocation lists last read. A revoked build is known by the
    /// digest of the build that is here (`builds`: the first ones' plugin builds, by path), read only when a list that
    /// applies names builds.
    fn mark_withdrawn(&self, packages_list: &mut [InstalledPackage], builds: &[Vec<PathBuf>]) -> Result<(), String> {
        let known = self.repositories().map_err(|e| e.to_string())?;
        let official_name = known.first().map(|r| r.name.clone()).unwrap_or_default();
        let official_lists = packages::kept_revocations(&packages::official().key)?;
        let mut by_key = BTreeMap::new();
        for (i, p) in packages_list.iter_mut().enumerate() {
            let mut lists = Lists { own: Vec::new(), official: official_lists.clone(), own_name: String::new(), official_name: official_name.clone() };
            if let Some(r) = known.iter().find(|r| r.address == p.repository) {
                let own = match by_key.get(&r.key) {
                    Some(cached) => cached,
                    None => {
                        let loaded = packages::kept_revocations(&r.key)?;
                        by_key.entry(r.key.clone()).or_insert(loaded)
                    }
                };
                lists.own.clone_from(own);
                lists.own_name.clone_from(&r.name);
            }
            let digests: Vec<String> = if lists.own.iter().chain(&lists.official).any(|r| !r.builds.is_empty()) {
                builds.get(i).into_iter().flatten().map(|path| self.build_digest(&path.to_string_lossy(), false)).collect()
            } else {
                Vec::new()
            };
            p.withdrawn = packages::withdrawal(&lists, &p.id, &p.version, &p.signers, &digests);
        }
        Ok(())
    }

    /// `Session::packageRemoval` (`packages.removal`).
    pub fn package_removal(&mut self, id: &str, version: &str) -> Result<PackageRemoval, String> {
        struct Unit {
            part: PackagePart,
            listed: bool,
            plugins: BTreeSet<PluginKey>,
            folders: Vec<PathBuf>,
            hashes: BTreeSet<String>,
            needs: Vec<(String, String)>,
            asset_ids: BTreeSet<String>,
            library_ids: BTreeSet<String>,
            app_ids: BTreeSet<String>,
        }
        struct Use {
            library: String,
            name: String,
            plugins: BTreeSet<PluginKey>,
            refs: Vec<AssetRef>,
            unknown: bool,
        }

        let assets = performance::assets_root()?;
        let here = platform();
        let mut units: Vec<Unit> = Vec::new();
        {
            let installed = self.installed_packages()?;
            let records = {
                let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                read_recorded()?.0
            };
            for p in installed {
                let mut u = Unit {
                    part: PackagePart {
                        id: p.id.clone(),
                        version: p.version.clone(),
                        kind: p.kind.clone(),
                        name: if p.name.is_empty() { p.id.clone() } else { p.name.clone() },
                        bytes: 0,
                    },
                    listed: true,
                    plugins: BTreeSet::new(),
                    folders: Vec::new(),
                    hashes: BTreeSet::new(),
                    needs: Vec::new(),
                    asset_ids: BTreeSet::new(),
                    library_ids: BTreeSet::new(),
                    app_ids: BTreeSet::new(),
                };
                for r in &records {
                    if r.package.id == p.id && r.package.version == p.version && r.package.kind == p.kind {
                        if p.kind == "plugin" || p.kind == "package" {
                            u.plugins.extend(r.plugins.iter().cloned());
                        }
                        u.needs.clone_from(&r.needs);
                    }
                }
                if p.kind == "asset" {
                    u.asset_ids.insert(p.id.clone());
                }
                if p.kind == "library" {
                    u.library_ids.insert(p.id.clone());
                }
                for q in &p.parts {
                    if q.kind == "assets" {
                        u.asset_ids.insert(q.id.clone());
                    } else if q.kind == "library" {
                        u.library_ids.insert(q.id.clone());
                    } else if q.kind == "app" {
                        u.app_ids.insert(q.id.clone());
                    }
                }
                for a in &u.asset_ids {
                    u.hashes.extend(asset_hashes(&assets, a));
                }
                for (f, i, v) in &u.plugins {
                    u.folders.push(real_folder(&store_folder(f, i, v)?.join(&here)));
                }
                units.push(u);
            }
        }

        // The asset libraries each stored plugin needs (assets.tsv).
        let home = data_home()?;
        for format in ["clap", "lv2"] {
            let Ok(dir) = fs::read_dir(home.join("Plugins").join(format)) else { continue };
            for entry in dir.flatten() {
                let Ok(bytes) = fs::read(entry.path().join("assets.tsv")) else { continue };
                let mut needs = Vec::new();
                for line in String::from_utf8_lossy(&bytes).split('\n') {
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    if let Some((a, b)) = line.split_once('\t') {
                        needs.push((a.to_owned(), b.to_owned()));
                    }
                }
                if needs.is_empty() {
                    continue;
                }
                let p = stored_identity(&entry.path());
                let key = (p.format.clone(), p.id.clone(), p.version.clone());
                if let Some(holder) = units.iter_mut().find(|u| u.plugins.contains(&key)) {
                    holder.needs.extend(needs);
                } else {
                    let mut plugins = BTreeSet::new();
                    plugins.insert(key);
                    units.push(Unit {
                        part: PackagePart {
                            id: p.id.clone(),
                            version: p.version,
                            kind: "plugin".into(),
                            name: if p.name.is_empty() { p.id } else { p.name },
                            bytes: 0,
                        },
                        listed: false,
                        plugins,
                        folders: vec![real_folder(&entry.path().join(&here))],
                        hashes: BTreeSet::new(),
                        needs,
                        asset_ids: BTreeSet::new(),
                        library_ids: BTreeSet::new(),
                        app_ids: BTreeSet::new(),
                    });
                }
            }
        }

        // What each library item with a document uses, and each Performance saved outside the library.
        let mut uses = Vec::new();
        let mut l = open_library()?;
        l.rescan();
        for item in l.items() {
            if item.in_place {
                continue;
            }
            let doc_name = item_types::item_type(&l.types, &item.kind).filter(|t| t.indexed()).map(|t| t.document.as_str());
            let Some(doc_name) = doc_name else {
                return Err(bad(format!("no item type {} in the library", item.kind)));
            };
            if doc_name.is_empty() {
                continue;
            }
            let document = Path::new(&item.path).join(doc_name);
            let mut u = Use {
                library: item.library.clone(),
                name: if item.name.is_empty() { "Untitled".into() } else { item.name.clone() },
                plugins: BTreeSet::new(),
                refs: Vec::new(),
                unknown: false,
            };
            match (assets_of(&document), plugins_of(&document)) {
                (Ok(refs), Ok(plugins)) => {
                    u.refs = refs;
                    u.plugins = plugins;
                }
                _ => u.unknown = true,
            }
            uses.push(u);
        }
        for (folder, saved) in asset_roots(&assets) {
            let document = folder.join("performance.json");
            let mut u = Use { library: String::new(), name: folder.to_string_lossy().into_owned(), plugins: BTreeSet::new(), refs: saved, unknown: false };
            if document.exists() {
                if let (Ok(refs), Ok(plugins)) = (assets_of(&document), plugins_of(&document)) {
                    u.refs = refs;
                    u.plugins = plugins;
                }
            } else if folder.parent().is_some_and(Path::exists) {
                continue;
            }
            uses.push(u);
        }

        // Collect loaded hosts (open Performance nodes and warm instances) to check asset/folder usage.
        struct LoadedHost {
            path: String,
            assets: Vec<AssetRef>,
        }
        let mut open_hosts = Vec::new();
        for &node_id in self.nodes.keys() {
            if let Some(node) = self.graph.node(node_id) {
                if !node.host.failure().is_empty() {
                    continue;
                }
                let path = node.host.descriptor(|d| d.path.to_string_lossy().into_owned());
                let deps = node
                    .host
                    .asset_dependencies()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(library, path, sha256, _)| AssetRef { library, path, sha256 })
                    .collect();
                open_hosts.push(LoadedHost { path, assets: deps });
            }
        }
        let mut warm_hosts = Vec::new();
        for w in &self.performance.warm {
            if let Some(host) = &w.host {
                let path = host.descriptor(|d| d.path.to_string_lossy().into_owned());
                let deps = host
                    .asset_dependencies()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(library, path, sha256, _)| AssetRef { library, path, sha256 })
                    .collect();
                warm_hosts.push(LoadedHost { path, assets: deps });
            }
        }

        let among = |going: &[(String, String)], u: &Unit| going.iter().any(|(gid, gver)| gid == &u.part.id && (gver.is_empty() || gver == &u.part.version));

        let dependents_of = |target_id: &str, target_ver: &str, going: &[(String, String)]| -> Vec<PackageDependent> {
            let target_slice = [(target_id.to_owned(), target_ver.to_owned())];
            let it: Vec<&Unit> = units.iter().filter(|u| among(&target_slice, u)).collect();
            let refs_match = |all: &[AssetRef]| {
                all.iter().any(|r| it.iter().any(|u| !u.asset_ids.is_empty() && (u.asset_ids.contains(&r.library) || u.hashes.contains(&r.sha256))))
            };
            let used = |x: &Use| {
                if x.unknown {
                    return it.iter().any(|u| u.part.kind != "library");
                }
                if it.iter().any(|u| u.library_ids.contains(&x.library)) {
                    return false;
                }
                refs_match(&x.refs) || it.iter().any(|u| u.plugins.iter().any(|k| x.plugins.contains(k)))
            };
            let loaded_match = |h: &LoadedHost| {
                refs_match(&h.assets) || it.iter().any(|u| u.folders.iter().any(|f| build_inside(&h.path, f)))
            };
            let met = |least: &str| {
                units.iter().any(|u| {
                    u.part.id == target_id
                        && !among(&target_slice, u)
                        && !among(going, u)
                        && (least.is_empty() || u.part.version.is_empty() || !repository::older(&u.part.version, least))
                })
            };
            let mut counts: BTreeMap<String, u32> = BTreeMap::new();
            let mut own = PackageDependent { kind: "own".into(), ..PackageDependent::default() };
            for x in &uses {
                if used(x) {
                    if !x.library.is_empty() {
                        *counts.entry(x.library.clone()).or_insert(0) += 1;
                    } else {
                        own.items += 1;
                        if own.examples.len() < 5 {
                            own.examples.push(x.name.clone());
                        }
                    }
                }
            }
            let mut out = Vec::new();
            for u in &units {
                if u.part.id == target_id || among(going, u) {
                    continue;
                }
                let needs = u.needs.iter().any(|(nid, nver)| nid == target_id && !met(nver));
                let mut items = 0u32;
                for lib_id in &u.library_ids {
                    if let Some(&c) = counts.get(lib_id) {
                        items = items.saturating_add(c);
                    }
                }
                if needs || items > 0 {
                    out.push(PackageDependent {
                        kind: u.part.kind.clone(),
                        id: u.part.id.clone(),
                        name: u.part.name.clone(),
                        version: u.part.version.clone(),
                        items,
                        examples: Vec::new(),
                    });
                }
            }
            if own.items > 0 {
                out.push(own);
            }
            if open_hosts.iter().any(loaded_match) {
                out.push(PackageDependent { kind: "open".into(), name: "the open Performance".into(), ..PackageDependent::default() });
            }
            if warm_hosts.iter().any(loaded_match) {
                out.push(PackageDependent { kind: "warm".into(), name: "an instance kept warm".into(), ..PackageDependent::default() });
            }
            out
        };

        let sized = |u: &Unit| -> Result<u64, String> {
            let mut n = 0u64;
            for lib_id in &u.library_ids {
                n = n.saturating_add(dir_bytes(&l.libraries().join(lib_id)));
            }
            for asset_id in &u.asset_ids {
                if let Some(root) = asset_library_root(&assets, asset_id) {
                    n = n.saturating_add(dir_bytes(&root));
                }
            }
            for (f, i, v) in &u.plugins {
                n = n.saturating_add(dir_bytes(&store_folder(f, i, v)?));
            }
            for app_id in &u.app_ids {
                for v in app_versions(app_id, true)? {
                    n = n.saturating_add(dir_bytes(&app_folder(app_id, &v)?));
                }
            }
            Ok(n)
        };

        let target = [(id.to_owned(), version.to_owned())];
        let mut out = PackageRemoval::default();
        let mut wanted: Vec<String> = Vec::new();
        let mut candidates: Vec<String> = Vec::new();
        for u in &units {
            if u.listed && among(&target, u) {
                let sz = sized(u)?;
                if wanted.is_empty() {
                    out.package = u.part.clone();
                    out.package.bytes = sz;
                    wanted.push(id.to_owned());
                } else {
                    out.package.version.clear();
                    out.package.bytes = out.package.bytes.saturating_add(sz);
                }
            }
        }
        if wanted.is_empty() {
            let suffix = if version.is_empty() { String::new() } else { format!(" {version}") };
            return Err(bad(format!("no package {id}{suffix} is installed")));
        }
        out.dependents = dependents_of(id, version, &[]);

        let mut i = 0;
        while i < wanted.len() {
            let cur = wanted.get(i).cloned().unwrap_or_default();
            for u in &units {
                if u.listed && u.part.id == cur && (i > 0 || among(&target, u)) {
                    for (nid, _) in &u.needs {
                        if !wanted.contains(nid) {
                            wanted.push(nid.clone());
                            candidates.push(nid.clone());
                        }
                    }
                }
            }
            i += 1;
        }

        let mut going = vec![(id.to_owned(), version.to_owned())];
        loop {
            let mut more = false;
            for c in &candidates {
                if going.iter().any(|(gid, _)| gid == c) || !dependents_of(c, "", &going).is_empty() {
                    continue;
                }
                let mut here_found = false;
                for u in &units {
                    if u.listed && u.part.id == *c {
                        let mut part = u.part.clone();
                        part.bytes = sized(u)?;
                        out.unused.push(part);
                        here_found = true;
                    }
                }
                if here_found {
                    going.push((c.clone(), String::new()));
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        let mut removed_libraries = BTreeSet::new();
        for u in units.iter().filter(|u| u.listed && among(&target, u)) {
            removed_libraries.extend(u.library_ids.iter().cloned());
        }
        let removed: Vec<_> = l.all_items().iter().filter(|item| removed_libraries.contains(&item.library)).cloned().collect();
        out.warnings = super::library::removal_warnings(&l, &assets, &removed);

        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    /// An asset library's ID is one plain name: a `\` or a drive in it reaches outside its folder on Windows. Here they are
    /// plain names, so a folder of that name is made and the check alone refuses it (#967).
    #[cfg(unix)]
    #[test]
    fn an_asset_library_id_is_one_plain_name() {
        let home = std::env::temp_dir().join(format!("oscairn-asset-root-{}", std::process::id()));
        let assets = home.join("assets");
        for id in ["org.example.ok", "a\\b", "C:x"] {
            std::fs::create_dir_all(home.join("AssetLibraries").join(id).join("1.0")).unwrap();
        }
        assert!(super::asset_library_root(&assets, "org.example.ok").is_some());
        for id in ["a\\b", "C:x"] {
            assert!(super::asset_library_root(&assets, id).is_none(), "{id}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}

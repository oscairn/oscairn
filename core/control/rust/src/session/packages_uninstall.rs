// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slice 5 of RFC 0049 stage 4 section 6: library.contents, library.uninstall,
//! packages.uninstall and packages.removePart (performance.cpp, package4.cpp, trust.cpp).

use super::packages_install::ModelsFor;
use super::packages_read::{
    app_folder, app_record, app_versions, asset_library_version, bad, forget_removed, make_tree_writable, open_library, present, read_recorded, remove_app,
    settle_apps, store_folder, stored_builds, stored_identity, write_recorded, InstalledPackage, PackagePart, PackagePartInfo, Recorded,
    RECORDED_MUTEX,
};
use super::{RemovalWarning, Session};
use crate::files::data_home;
use crate::json::{self, Value};
use oscairn_package::container::Container;
use oscairn_package::manifest::{Kind, Manifest};
use oscairn_package::read::read_manifest;
use oscairn_package::rules::{known_platform, platform};
use oscairn_package::signing::{key_id, Signature};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// `Control::Signer`: who signed an archive, plugin build or app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signer {
    pub kind: String,
    pub name: String,
    pub version: String,
    pub platform: String,
    pub status: String,
    pub key: String,
    pub key_name: String,
    pub public_key: String,
    pub id: String,
    pub permissions: Vec<String>,
    pub granted: Option<Vec<String>>,
}

/// One item in an archive listing (`library.contents`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchiveItem {
    pub kind: String,
    pub id: String,
    pub name: String,
    /// The optional part that holds it; empty in a required one.
    pub part: String,
}

/// A plugin or an app in an archive listing (`library.contents`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchiveProgram {
    pub kind: &'static str,
    pub id: String,
    pub version: String,
    pub name: String,
}

/// `Control::Archive`: contents of a package or library archive (`library.contents`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub items: Vec<ArchiveItem>,
    pub code: Vec<Signer>,
    pub signer: Signer,
    pub license: String,
    pub source_url: String,
    pub source_revision: String,
    pub format: u32,
    pub release: String,
    pub parts: Vec<PackagePartInfo>,
    pub models_for: Option<ModelsFor>,
    /// The plugins and apps it holds for this device, each ID once: what may be chosen beside the items (RFC 0006).
    pub programs: Vec<ArchiveProgram>,
}

impl Default for Archive {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: String::new(),
            items: Vec::new(),
            code: Vec::new(),
            signer: Signer::default(),
            license: String::new(),
            source_url: String::new(),
            source_revision: String::new(),
            format: 3,
            release: String::new(),
            parts: Vec::new(),
            models_for: None,
            programs: Vec::new(),
        }
    }
}

pub(super) fn refuse(why: impl AsRef<str>) -> String {
    format!("refused: {}", why.as_ref())
}

fn remove_dir_ignoring_missing(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `deleteAppData` (`performance.cpp`): remove an app's data folder (without following a symlink)
/// and its publisher ownership record.
fn delete_app_data(id: &str) -> Result<(), String> {
    let data = data_home()?.join("AppData").join(id);
    make_tree_writable(&data);
    if fs::symlink_metadata(&data).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = fs::remove_file(&data);
    } else {
        let _ = fs::remove_dir_all(&data);
    }
    let owner = data_home()?.join("AppOwners").join(id.to_ascii_lowercase());
    let _ = fs::remove_file(owner);
    Ok(())
}

pub(super) fn format_package4_error(err: oscairn_package::Error) -> String {
    let text = err.to_string();
    if text.starts_with("not a usable") {
        text
    } else {
        format!("not a usable Oscairn package: {text}")
    }
}

pub(super) fn looks_like_zip(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(&magic, b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08")
}

impl Archive {
    fn add_program(&mut self, kind: &'static str, id: &str, version: &str, name: &str) {
        if !self.programs.iter().any(|x| x.kind == kind && x.id == id) {
            self.programs.push(ArchiveProgram { kind, id: id.to_owned(), version: version.to_owned(), name: name.to_owned() });
        }
    }
}

pub(super) struct OpenedPackage4 {
    pub(super) manifest: Manifest,
    pub(super) signature: Option<Signature>,
    pub(super) here: Vec<bool>,
}

/// `openPackage4` (`package4.cpp`): open a format 4 `.olib` or package folder and verify its
/// manifest and optional signature, returning `Ok(None)` when `path` is not a format 4 container.
pub(super) fn open_package4(path: &Path) -> Result<Option<OpenedPackage4>, String> {
    let is_dir = fs::metadata(path).is_ok_and(|m| m.is_dir());
    if is_dir && !fs::metadata(path.join("blobs")).is_ok_and(|m| m.is_dir()) {
        return Ok(None);
    }
    if !is_dir && !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return Ok(None);
    }
    let container = match Container::open(path) {
        Ok(c) => c,
        Err(oscairn_package::Error::Io(_, _)) if !is_dir => return Ok(None),
        Err(oscairn_package::Error::Refused(why)) if !is_dir && why == "it is not a zip file" => return Ok(None),
        Err(oscairn_package::Error::Refused(why)) if why.contains("an entry that is not library.json") => return Ok(None),
        Err(e) => return Err(format_package4_error(e)),
    };
    let is_v4 = json::parse(container.manifest())
        .and_then(|v| match v.member("format") {
            Some(Value::String(s)) => Some(s == "oscairn.package"),
            _ => None,
        })
        .unwrap_or(false);
    if !is_v4 {
        return Ok(None);
    }
    let (manifest, signature) = read_manifest(&container).map_err(format_package4_error)?;
    let here: Vec<bool> = manifest.parts.iter().map(|p| container.has(&p.listing)).collect();
    Ok(Some(OpenedPackage4 { manifest, signature, here }))
}

impl Session {
    /// `Session::judge` (`trust.cpp`): revoked wins, then trusted for `kind`'s scope, else unknown or unsigned.
    pub(super) fn judge(&self, kind: &str, signatures: &[Signature]) -> Result<Signer, String> {
        let mut out = Signer {
            kind: kind.to_owned(),
            status: if signatures.is_empty() { "unsigned" } else { "unknown" }.to_owned(),
            ..Signer::default()
        };
        let Some(first) = signatures.first() else { return Ok(out) };
        let scope = match kind {
            "plugin" => "plugins",
            "app" => "apps",
            _ => "content",
        };
        let keys = self.trust_keys_with_built_in()?;
        out.key = key_id(&first.key);
        out.public_key = first.key.clone();
        for s in signatures {
            for k in &keys {
                if k.key == s.key {
                    if k.revoked {
                        out.status = "revoked".to_owned();
                        out.key = k.id.clone();
                        out.key_name = k.name.clone();
                        out.public_key = k.key.clone();
                        return Ok(out);
                    }
                    if out.status != "trusted" && k.scope.iter().any(|x| x == scope) {
                        out.status = "trusted".to_owned();
                        out.key = k.id.clone();
                        out.key_name = k.name.clone();
                        out.public_key = k.key.clone();
                    }
                }
            }
        }
        Ok(out)
    }

    /// `Session::archiveContents` (`performance.cpp`): inspect a format 4 package (or legacy format 3 archive).
    pub fn archive_contents(&self, file: &str) -> Result<Archive, String> {
        let path = Path::new(file);
        if let Some(OpenedPackage4 { manifest: p, signature, here: here_flags }) = open_package4(path)? {
            let mut kind = "package".to_owned();
            for part in &p.parts {
                if part.kind == Kind::Library && part.id == p.id {
                    if let Some(first) = part.items.first() {
                        if first.id == p.id {
                            kind = first.kind.clone();
                        }
                    }
                }
            }
            let sig_slice: &[Signature] = match signature.as_ref() {
                Some(s) if !s.key.is_empty() => std::slice::from_ref(s),
                _ => &[],
            };
            let models_for = match &p.models_for {
                Some(mf) => Some(self.describe_models_for(&mf.id, &mf.version, "", "", false)?),
                None => None,
            };
            let mut out = Archive {
                id: p.id,
                name: p.name,
                kind,
                items: Vec::new(),
                code: Vec::new(),
                signer: self.judge("archive", sig_slice)?,
                license: p.license,
                source_url: p.source_url,
                source_revision: p.source_revision,
                format: 4,
                release: p.release,
                parts: Vec::new(),
                models_for,
                programs: Vec::new(),
            };
            let this_platform = platform();
            for (idx, part) in p.parts.iter().enumerate() {
                let here = here_flags.get(idx).copied().unwrap_or(false);
                out.parts.push(PackagePartInfo {
                    kind: part.kind.name().to_owned(),
                    role: if part.optional { "optional" } else { "required" }.to_owned(),
                    id: part.id.clone(),
                    version: part.version.clone(),
                    name: part.name.clone(),
                    platform: part.platform.clone(),
                    items: u32::try_from(part.items.len()).unwrap_or(u32::MAX),
                    size: 0,
                    installed: part.installed,
                    here,
                    status: String::new(),
                });
                if here {
                    for i in &part.items {
                        out.items.push(ArchiveItem {
                            kind: i.kind.clone(),
                            id: i.id.clone(),
                            name: i.name.clone(),
                            part: if part.optional { part.id.clone() } else { String::new() },
                        });
                    }
                }
                if here && part.platform == this_platform {
                    if part.kind == Kind::App {
                        out.add_program("app", &part.id, &part.version, &part.name);
                    }
                    for b in &part.builds {
                        let name = p.plugins.iter().find(|q| q.format == b.format && q.id == b.id && q.version == b.version).map_or("", |q| &q.name);
                        out.add_program("plugin", &b.id, &b.version, name);
                    }
                }
                if here && part.kind == Kind::App && part.platform == this_platform {
                    let versions = app_versions(&part.id, false)?;
                    if !versions.iter().any(|v| v == &part.version) {
                        let mut s = self.judge("app", &part.signatures)?;
                        s.name = part.name.clone();
                        s.version = part.version.clone();
                        s.platform = part.platform.clone();
                        out.code.push(s);
                    }
                }
                if here {
                    for b in &part.builds {
                        if !stored_builds(&b.format, &b.id, &b.version)?.contains_key(&part.platform) {
                            let mut s = self.judge("plugin", &b.signatures)?;
                            s.version = b.version.clone();
                            s.platform = part.platform.clone();
                            for q in &p.plugins {
                                if q.format == b.format && q.id == b.id && q.version == b.version {
                                    s.name = q.name.clone();
                                }
                            }
                            out.code.push(s);
                        }
                    }
                }
            }
            return Ok(out);
        }
        // shortcut: legacy format 3 archive inspection (package.cpp's readPackage) is not ported to Rust yet;
        // oscairn_package handles all format 4 zips and folders. Non-zip files match package.cpp:405 verbatim.
        let is_dir = fs::metadata(path).is_ok_and(|m| m.is_dir());
        if !is_dir && !looks_like_zip(path) {
            return Err("not a usable Oscairn archive: it is not a zip archive".to_owned());
        }
        Err("not a usable Oscairn archive: format 3 archives are not supported by the Rust session yet".to_owned())
    }

    /// `Session::uninstallLibrary(id)` (`performance.cpp`).
    pub fn uninstall_library(&mut self, id: &str) -> Result<(), String> {
        self.uninstall_library_even_if_used(id, false)
    }

    /// `Session::uninstallLibrary(id, evenIfUsed)` (`performance.cpp`), including `#586` declared
    /// `r.needs` checks against the library itself and any format 4 package holding it.
    pub fn uninstall_library_even_if_used(&mut self, id: &str, even_if_used: bool) -> Result<(), String> {
        let mut lib = open_library()?;
        let all = lib.installed();
        if !all.iter().any(|x| x.id == id) {
            return Err(bad("no such library installed"));
        }
        if !even_if_used {
            let assets = data_home()?.join("assets");
            let mut holders = vec![id.to_owned()];
            let records = {
                let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                read_recorded()?.0
            };
            for r in &records {
                if r.package.kind == "package"
                    && present(r, &all, &assets)?
                    && r.package.id != id
                    && r.package.parts.iter().any(|q| q.kind == "library" && q.id == id)
                {
                    holders.push(r.package.id.clone());
                }
            }
            for h in &holders {
                let mut list = String::new();
                let mut n: usize = 0;
                for r in &records {
                    if r.package.id != *h && present(r, &all, &assets)? && r.needs.iter().any(|dep| dep.0 == *h) {
                        if !list.is_empty() {
                            list.push_str(", ");
                        }
                        list.push_str(&r.package.id);
                        if !r.package.version.is_empty() {
                            list.push(' ');
                            list.push_str(&r.package.version);
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    return Err(bad(format!("{h} is needed by {list}; remove {} first", if n == 1 { "it" } else { "them" })));
                }
            }
        }
        remove_dir_ignoring_missing(&lib.libraries().join(id))?;
        let _ = lib.rescan();
        lib.forget_orphans();
        self.library = None;
        self.item_listing.forget();
        forget_removed(&lib.installed())?;
        Ok(())
    }

    /// `Session::removePackagePart` (`performance.cpp`): remove an optional library part of an
    /// installed format 4 package.
    pub fn remove_package_part(&mut self, id: &str, part: &str) -> Result<Vec<RemovalWarning>, String> {
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut all, _) = read_recorded()?;
        let Some(r) = all.iter_mut().find(|x| x.package.id == id && x.package.kind == "package") else {
            return Err(refuse(format!("no package {id} with parts is installed")));
        };
        let qi = r.package.parts.iter().position(|x| x.id == part && x.kind == "library");
        let Some(idx) = qi.filter(|&i| r.package.parts.get(i).is_some_and(|p| p.role == "optional")) else {
            return Err(refuse(format!("{part} is not an optional part of {id} installed here")));
        };
        let mut lib = open_library()?;
        lib.rescan();
        let removed: Vec<_> = lib.all_items().iter().filter(|item| item.library == part).cloned().collect();
        let warnings = super::library::removal_warnings(&lib, &data_home()?.join("assets"), &removed);
        let _ = fs::remove_dir_all(lib.libraries().join(part));
        if idx < r.grants.len() {
            r.grants.remove(idx);
        }
        if idx < r.part_builds.len() {
            r.part_builds.remove(idx);
        }
        if idx < r.listings.len() {
            r.listings.remove(idx);
        }
        r.package.parts.remove(idx);
        r.optional.retain(|o| o != part);
        write_recorded(&all)?;
        let _ = lib.rescan();
        lib.forget_orphans();
        self.library = None;
        self.item_listing.forget();
        Ok(warnings)
    }

    /// `refuseDependents` (`performance.cpp`): refuse removal when another installed package depends on it.
    fn refuse_dependents(&mut self, id: &str, version: &str, kind: &str) -> Result<(), String> {
        let all = self.installed_packages()?;
        let Some(p) = all.into_iter().find(|x| x.id == id && x.kind == kind && (version.is_empty() || x.version == version)) else {
            return Ok(());
        };
        let mut list = String::new();
        let mut n: usize = 0;
        for d in self.package_removal(id, &p.version)?.dependents {
            if matches!(d.kind.as_str(), "library" | "plugin" | "asset" | "package") {
                if !list.is_empty() {
                    list.push_str(", ");
                }
                list.push_str(&d.id);
                if !d.version.is_empty() {
                    list.push(' ');
                    list.push_str(&d.version);
                }
                n += 1;
            }
        }
        if n > 0 {
            return Err(bad(format!("{id} is needed by {list}; remove {} first", if n == 1 { "it" } else { "them" })));
        }
        Ok(())
    }

    /// Whether a plugin of the open Performance runs from the build folder `here`, a real path, as a host loads by its own.
    pub(super) fn plays_build(&self, here: &Path) -> bool {
        self.nodes.keys().filter_map(|&n| self.graph.node(n)).any(|node| {
            node.host.failure().is_empty() && crate::files::build_inside(&node.host.descriptor(|d| d.path.to_string_lossy().into_owned()), here)
        })
    }

    /// `Session::removePlugin(..., evenIfUsed)` (`performance.cpp`).
    pub(super) fn remove_plugin_inner(&mut self, format: &str, id: &str, version: &str, for_platform: &str, even_if_used: bool) -> Result<(), String> {
        if !for_platform.is_empty() && !known_platform(for_platform) {
            return Err(bad(format!("unknown platform {for_platform}")));
        }
        let folder = store_folder(format, id, version)?;
        let p = stored_identity(&folder);
        if p.id != id || p.version != version || p.format != format {
            return Err(bad("that plugin is not installed"));
        }
        let this_platform = platform();
        if !even_if_used && (for_platform.is_empty() || for_platform == this_platform) {
            let holders: Vec<InstalledPackage> = {
                let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                read_recorded()?
                    .0
                    .into_iter()
                    .filter(|r| r.plugins.iter().any(|(f, i, v)| f == format && i == id && v == version))
                    .map(|r| r.package)
                    .collect()
            };
            for h in holders {
                self.refuse_dependents(&h.id, &h.version, &h.kind)?;
            }
        }
        if for_platform.is_empty() || for_platform == this_platform {
            let here = crate::files::real_folder(&folder.join(&this_platform));
            if self.plays_build(&here) {
                let label = if p.name.is_empty() { id } else { &p.name };
                return Err(bad(format!("the open Performance plays {label}; remove it from the Performance or open another first")));
            }
        }
        if !for_platform.is_empty() {
            let target = folder.join(for_platform);
            if !fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
                return Err(bad(format!("that plugin has no {for_platform} build installed")));
            }
            remove_dir_ignoring_missing(&target)?;
            if !stored_builds(format, id, version)?.is_empty() {
                let lib = open_library()?;
                forget_removed(&lib.installed())?;
                return Ok(());
            }
        }
        if let (Some(parent), Some(fname)) = (folder.parent(), folder.file_name().and_then(|n| n.to_str())) {
            let gone = parent.join(format!(".{fname}.removing"));
            let _ = fs::remove_dir_all(&gone);
            fs::rename(&folder, &gone).map_err(|e| format!("{}: {e}", folder.display()))?;
            let _ = fs::remove_dir_all(&gone);
        }
        let lib = open_library()?;
        forget_removed(&lib.installed())?;
        Ok(())
    }

    fn remove_matching_packages(
        &mut self,
        records: &[Recorded],
        removed: &mut Vec<PackagePart>,
        which: &str,
        at: &str,
        anyway: bool,
        with_data: bool,
    ) -> Result<(), String> {
        let assets = data_home()?.join("assets");
        for p in self.installed_packages()? {
            if p.id != which || (!at.is_empty() && p.version != at) {
                continue;
            }
            match p.kind.as_str() {
                "library" => self.uninstall_library_even_if_used(&p.id, anyway)?,
                "asset" => self.uninstall_asset_library_with_force(&p.id, anyway)?,
                "package" => {
                    {
                        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        let (mut all, _) = read_recorded()?;
                        all.retain(|x| !(x.package.id == p.id && x.package.kind == "package"));
                        write_recorded(&all)?;
                    }
                    let held_library = |lib_id: &str| {
                        records
                            .iter()
                            .any(|r| r.package.id != p.id && r.package.parts.iter().any(|x| x.kind == "library" && x.id == lib_id))
                    };
                    let mut lib = open_library()?;
                    for q in &p.parts {
                        if q.kind == "library" && !held_library(&q.id) {
                            let _ = fs::remove_dir_all(lib.libraries().join(&q.id));
                        }
                    }
                    let _ = lib.rescan();
                    lib.forget_orphans();
                    self.library = None;
                    self.item_listing.forget();
                    for r in records {
                        if r.package.id == p.id && r.package.kind == "package" {
                            for (f, i, v) in &r.plugins {
                                let held_plugin = records
                                    .iter()
                                    .any(|o| o.package.id != p.id && o.plugins.iter().any(|(of, oi, ov)| of == f && oi == i && ov == v));
                                if stored_identity(&store_folder(f, i, v)?).id == *i && !held_plugin {
                                    self.remove_plugin_inner(f, i, v, "", anyway)?;
                                }
                            }
                        }
                    }
                    for q in &p.parts {
                        if q.kind == "assets" && !asset_library_version(&assets, &q.id).is_empty() {
                            let _ = self.uninstall_asset_library_with_force(&q.id, false);
                        }
                    }
                    for q in &p.parts {
                        let held_app = records
                            .iter()
                            .any(|r| r.package.id != p.id && r.package.parts.iter().any(|x| x.kind == "app" && x.id == q.id));
                        if q.kind == "app" && !held_app {
                            for v in app_versions(&q.id, true)? {
                                remove_app(&app_folder(&q.id, &v)?);
                            }
                            if with_data {
                                delete_app_data(&q.id)?;
                            }
                        }
                    }
                }
                _ => {
                    for r in records {
                        if r.package.id == p.id && r.package.version == p.version && r.package.kind == p.kind {
                            for (f, i, v) in &r.plugins {
                                if stored_identity(&store_folder(f, i, v)?).id == *i {
                                    self.remove_plugin_inner(f, i, v, "", anyway)?;
                                }
                            }
                        }
                    }
                }
            }
            let name = if p.name.is_empty() { p.id.clone() } else { p.name };
            removed.push(PackagePart { id: p.id, version: p.version, kind: p.kind, name, bytes: 0 });
        }
        Ok(())
    }

    /// `Session::uninstallPackage` (`performance.cpp`): remove an installed package and any chosen
    /// unused dependencies, refusing when in use unless `even_if_used`.
    pub fn uninstall_package(
        &mut self,
        id: &str,
        version: &str,
        with_unused: &[String],
        all_unused: bool,
        even_if_used: bool,
        with_data: bool,
    ) -> Result<Vec<PackagePart>, String> {
        settle_apps()?;
        let removal = self.package_removal(id, version)?;
        let name = if removal.package.version.is_empty() {
            removal.package.name.clone()
        } else {
            format!("{} {}", removal.package.name, removal.package.version)
        };
        let mut list = String::new();
        for d in &removal.dependents {
            if d.kind == "open" {
                return Err(bad(format!("the open Performance uses {name}; remove it from the Performance or open another first")));
            }
            if d.kind == "warm" {
                return Err(bad(format!("an instance of {name} is kept warm for the next Performance change; let it go first (memory.release)")));
            }
            if !list.is_empty() {
                list.push_str(", ");
            }
            if d.kind == "own" {
                list.push_str(&format!("{} of your own", d.items));
            } else if (d.kind == "library" || d.kind == "package") && d.items > 0 {
                list.push_str(&format!("{} ({} {})", d.name, d.items, if d.items == 1 { "item" } else { "items" }));
            } else if d.kind == "library" || d.version.is_empty() {
                list.push_str(&d.name);
            } else {
                list.push_str(&format!("{} {}", d.name, d.version));
            }
        }
        if !list.is_empty() && !even_if_used {
            return Err(bad(format!("{name} is used by {list}; nothing was removed")));
        }
        if self.budget.app_running.is_some() {
            for p in self.installed_packages()? {
                if p.id == id && (version.is_empty() || p.version == version) {
                    for q in &p.parts {
                        if q.kind == "app" && self.is_app_running(&q.id) {
                            return Err(bad(format!("{} is running; close it before removing {name}", q.name)));
                        }
                    }
                }
            }
        }
        let records = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            read_recorded()?.0
        };
        let mut removed = Vec::new();
        self.remove_matching_packages(&records, &mut removed, id, version, true, with_data)?;
        let mut last = String::new();
        for u in &removal.unused {
            let prev = std::mem::replace(&mut last, u.id.clone());
            if u.id != prev && (all_unused || with_unused.iter().any(|x| x == &u.id)) {
                self.remove_matching_packages(&records, &mut removed, &u.id, "", false, false)?;
            }
        }
        Ok(removed)
    }

    /// `Session::appStarted` (`performance.cpp`): an updated app started once, so earlier versions go.
    pub fn app_started(&self, app: &str, version: &str) -> Result<String, String> {
        settle_apps()?;
        let versions = app_versions(app, false)?;
        if versions.last().map(String::as_str) != Some(version) {
            return Err(bad(format!("the app {app} {version} is not the newest installed")));
        }
        for v in app_versions(app, true)? {
            if v != version {
                remove_app(&app_folder(app, &v)?);
            }
        }
        Ok(version.to_owned())
    }

    /// `Session::appFailed` (`performance.cpp`): roll back to the previous installed version.
    pub fn app_failed(&self, app: &str, version: &str) -> Result<String, String> {
        settle_apps()?;
        let versions = app_versions(app, false)?;
        if versions.last().map(String::as_str) != Some(version) {
            return Err(bad(format!("the app {app} {version} is not the newest installed")));
        }
        let Some(back) = versions.len().checked_sub(2).and_then(|i| versions.get(i)) else {
            return Err(bad(format!("the app {app} {version} has no earlier version here to go back to")));
        };
        let Some(kept) = app_record(app, back) else {
            return Err(bad(format!("the record of the app {app} {back} here cannot be read, so it is not made the app again")));
        };
        {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let (mut all, _) = read_recorded()?;
            let plat = platform();
            for r in &mut all {
                for (i, q) in r.package.parts.iter_mut().enumerate() {
                    if q.kind == "app" && q.id == app && q.platform == plat {
                        q.version = back.clone();
                        q.installed = kept.installed;
                        if !kept.name.is_empty() {
                            q.name = kept.name.clone();
                        }
                        if let Some(listing) = r.listings.get_mut(i) {
                            *listing = kept.listing.clone();
                        }
                        if let Some(grants) = r.grants.get_mut(i) {
                            *grants = kept.permissions.clone();
                        }
                    }
                }
            }
            write_recorded(&all)?;
        }
        remove_app(&app_folder(app, version)?);
        Ok(back.clone())
    }

    /// `Session::removeAppData` (`performance.cpp`): delete an uninstalled app's data folder by exact ID.
    pub fn remove_app_data(&self, app: &str) -> Result<(), String> {
        let lower = app.to_ascii_lowercase();
        let home = data_home()?;
        if let Ok(dir) = fs::read_dir(home.join("Apps")) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let base = name.rsplit_once('@').map_or(name.as_str(), |(b, _)| b);
                if base.eq_ignore_ascii_case(&lower) {
                    return Err(bad(format!("the app {base} is installed; remove its package with its data instead")));
                }
            }
        }
        if let Ok(dir) = fs::read_dir(home.join("AppData")) {
            for entry in dir.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name != app && name.eq_ignore_ascii_case(&lower) {
                    return Err(bad(format!("no data is kept under exactly the ID {app}; it is {name}'s")));
                }
            }
        }
        if self.is_app_running(app) {
            return Err(bad(format!("the app {app} is running; close it first")));
        }
        delete_app_data(app)
    }
}

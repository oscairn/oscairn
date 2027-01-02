// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slices 7a–7b of RFC 0049 stage 4 section 6: `library.install`, `packages.list`,
//! `packages.install`, `packages.addPart`, `packages.job`, and shared format 4 install helpers
//! (`install_parts`, `record_parts`, `held_listings`, `verified_held_builds`, `store_build`,
//! `confirm_apps`).
//!
//! Matches `core/control/src/performance.cpp`, `core/control/src/package4.cpp`, and
//! `core/control/src/packages.cpp`.

use super::assets::{library_name, register_library};
use super::install_undo::{recover_installs, InstallUndo};
use super::export::{assets_of, content_ref, resolve_asset, with_build_names};
use super::packages_fetch::{fetch_all, reuse, Download, Plan, CANCELED};
use super::packages_choose;
use super::packages_read::{
    app_folder, app_record, app_versions, asset_installed_libraries, asset_library_root, asset_library_version, bad, make_tree_writable, open_library, present,
    read_bounded, read_recorded, recorded_file, remove_app, same_version, settle_apps, store_folder, stored_builds, stored_plugin, write_recorded,
    InstalledPackage, PackagePartInfo, PluginKey, Recorded, RECORDED_MUTEX,
};
use super::packages_uninstall::{format_package4_error, looks_like_zip, open_package4, refuse, OpenedPackage4, Signer};
use super::performance::{assets_root, missing_items_of, saved_item_dependencies, sha256_file, ItemDependency};
use super::{samples, Session};
use crate::files::info::{self, Origin};
use crate::files::item_types::{self, ItemType};
use crate::files::library::{remove_stale_staging, reserved_name, staging_folder, time_known};
use crate::files::packages::{self, Lists, Repository, Withdrawal};
use crate::files::repository::{self, Index, Seen};
use crate::files::setlist;
use crate::files::signing::{self, read_signatures, write_signatures};
use crate::files::{data_home, write_atomically, write_atomically_bytes};
use crate::json::{self, quote, Value};
use oscairn_package::container::Container;
use oscairn_package::manifest::{Dependency, Item, Kind, Manifest, Part};
use oscairn_package::read::{self as pkg_read, Package as Package4, PartState, Selection, SkipPart};
use oscairn_package::rules::{plain_id, platform};
use oscairn_package::signing::{item_message, key_id, verify, Signature};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const OSCAIRN_VERSION: &str = match option_env!("OSCAIRN_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const APP_PERMISSIONS: [&str; 10] = ["play", "edit", "library", "system", "controls", "midi", "audio", "background", "network", "files"];

/// `Control::AppConsent` (#710): what the person confirmed for one app in the install prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppConsent {
    pub version: String,
    pub key: String,
    pub permissions: Vec<String>,
}

/// `Control::CodeRefused` (#719): refusal carrying a structured `reason` and judged signers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeRefused {
    pub reason: String,
    pub message: String,
    pub code: Vec<Signer>,
}

/// Failure returned by `library.install` / `install_parts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallError {
    CodeRefused(CodeRefused),
    Invalid(String),
    Failed(String),
}

impl From<String> for InstallError {
    fn from(message: String) -> Self {
        InstallError::Failed(message)
    }
}

/// RFC 0052: soft relation of a model package to the plugin package it provides models for.
/// Never triggers a dependency fetch; carries a warning and trusted repository link when absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelsFor {
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub warning: String,
    pub repository: String,
    pub repository_name: String,
}

/// `Control::Installed`: outcome of installing an archive or package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub added: u32,
    pub skipped: u32,
    pub other_build: bool,
    pub notes: Vec<String>,
    pub code: Vec<Signer>,
    pub dependencies: Vec<(String, String)>,
    /// RFC 0052's missingItems: each model item the installed Performances and Sounds name that neither the
    /// archive nor the device has with that hash, sorted.
    pub missing_items: Vec<ItemDependency>,
    pub models_for: Option<ModelsFor>,
}

/// One version of a repository package in `packages.job` (`Control::PackageVersion`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackageVersion {
    pub version: String,
    pub channel: String,
    pub yanked: String,
    pub incompatible: String,
    pub sha256: String,
    pub size: u64,
    pub installed: u64,
    pub types: BTreeMap<String, u64>,
    pub dependencies: Vec<(String, String)>,
    pub withdrawn: Withdrawal,
    pub parts: Vec<PackagePartInfo>,
    pub exports: Vec<(String, String)>,
    pub models_for: Option<ModelsFor>,
}

/// One RFC 0052 catalog match, with the repository address needed by `packages.install`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoundItem {
    pub repository: String,
    pub package: String,
    pub release: String,
    pub part: String,
    pub id: String,
    pub sha256: String,
    pub exact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindItemError {
    Invalid(String),
    Failed(String),
}

impl From<String> for FindItemError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// One package listed by a repository in `packages.job` (`Control::RepositoryPackage`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RepositoryPackage {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub license: String,
    pub publisher: String,
    pub publisher_key: String,
    pub tags: Vec<String>,
    pub versions: Vec<PackageVersion>,
}

/// `Control::PackageJob`: state of an async repository list/install job.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackageJob {
    pub id: u64,
    pub state: String,
    pub error: String,
    pub reason: String,
    pub repository: String,
    pub name: String,
    pub claimed_name: String,
    pub root_key: String,
    pub serial: u64,
    pub packages: Vec<RepositoryPackage>,
    pub package: String,
    pub version: String,
    pub installed: Installed,
    /// While an install runs: the bytes downloaded, and those to download in all as far as is known yet.
    pub progress: Option<(u64, u64)>,
    /// What `packages.lookup` found, for its jobs only.
    pub lookup: Option<super::Lookup>,
    /// An install's steps (#986), none for a listing or a lookup: its dependency plan, each package it fetches, and an
    /// archive's import last.
    pub steps: Vec<PackageJobStep>,
    /// The step under way, from 1 (the last when all are done), of `total_steps`.
    pub current_step: u32,
    pub total_steps: u32,
    /// The whole install's share done, 0 to 100 (100 only once every step is done).
    pub percent: u8,
    /// What is installing: the archive's file name, or the package's name.
    pub title: String,
    /// The audio is paused while it runs.
    pub audio_paused: bool,
}

/// One step of an install job (#986).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackageJobStep {
    /// `plan` (what it needs found), `package` (one fetched) or `import` (an archive's own items going in).
    pub kind: String,
    /// The package's ID; empty for `plan` and `import`.
    pub id: String,
    pub label: String,
    pub version: String,
    /// The plan's count of packages.
    pub detail: String,
    /// Bytes to download (a package) or the archive's size (an import); 0 when not known.
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// `pending`, `active`, `done` or `failed`.
    pub state: String,
}

impl PackageJobStep {
    fn new(kind: &str, label: String) -> Self {
        Self { kind: kind.to_owned(), label, state: "pending".to_owned(), ..Self::default() }
    }

    fn package(p: &repository::Package, v: &repository::Version) -> Self {
        let label = if p.name.is_empty() { p.id.clone() } else { p.name.clone() };
        Self { id: p.id.clone(), version: v.version.clone(), total_bytes: v.size, ..Self::new("package", label) }
    }
}

fn lock_plan(d: &Download) -> std::sync::MutexGuard<'_, Plan> {
    d.plan.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// An install job's first steps: the plan under way, and for an archive its import, waiting.
fn plan_begins(d: &Download, title: String, import: Option<PackageJobStep>) {
    let mut plan = lock_plan(d);
    plan.title = title;
    plan.steps = vec![PackageJobStep { state: "active".to_owned(), ..PackageJobStep::new("plan", "Dependency plan".to_owned()) }];
    plan.steps.extend(import);
}

/// The plan is made: its packages go in after it, before an import.
fn planned(d: &Download, packages: Vec<PackageJobStep>) {
    let mut plan = lock_plan(d);
    if let Some(first) = plan.steps.first_mut() {
        first.state = "done".to_owned();
    }
    let at = plan.steps.len().min(1);
    plan.steps.splice(at..at, packages);
    count_packages(&mut plan.steps);
}

/// The plan's detail: how many packages come.
fn count_packages(steps: &mut [PackageJobStep]) {
    let n = steps.iter().filter(|s| s.kind == "package").count();
    if let Some(first) = steps.first_mut().filter(|s| s.kind == "plan") {
        first.detail = match n {
            0 => "No extra packages".to_owned(),
            1 => "1 package".to_owned(),
            _ => format!("{n} packages"),
        };
    }
}

/// A package's fetch begins: its planned step, or one added after the last begun for a package a fetched manifest named
/// that its index entry did not, so the steps stay in the order fetched.
fn step_begins(d: &Download, p: &repository::Package, v: &repository::Version) {
    let mut plan = lock_plan(d);
    if plan.steps.is_empty() {
        return; // not an install with a plan
    }
    let at = match plan.steps.iter().position(|s| s.kind == "package" && s.id == p.id && s.state == "pending") {
        Some(at) => at,
        None => {
            let at = plan.steps.iter().rposition(|s| s.state != "pending").map_or(0, |i| i + 1);
            plan.steps.insert(at, PackageJobStep::package(p, v));
            count_packages(&mut plan.steps);
            at
        }
    };
    plan.base = d.here.load(Ordering::Relaxed);
    if let Some(step) = plan.steps.get_mut(at) {
        step.version.clone_from(&v.version);
        step.state = "active".to_owned();
    }
}

/// The active step ends: done with all its bytes, or failed with those it had.
fn step_ends(d: &Download, ok: bool) {
    let mut plan = lock_plan(d);
    let got = d.here.load(Ordering::Relaxed).saturating_sub(plan.base);
    if let Some(step) = plan.steps.iter_mut().find(|s| s.state == "active") {
        if ok {
            step.total_bytes = step.total_bytes.max(got);
            step.done_bytes = step.total_bytes;
            step.state = "done".to_owned();
        } else {
            step.done_bytes = got;
            step.state = "failed".to_owned();
        }
    }
}

/// The fetching ends: a failure fails the step under way; else the packages planned that were not needed after all go.
fn plan_ends(d: &Download, ok: bool) {
    if !ok {
        return step_ends(d, false);
    }
    let mut plan = lock_plan(d);
    plan.steps.retain(|s| s.kind != "package" || s.state != "pending");
    count_packages(&mut plan.steps);
}

/// The import of an archive ends.
fn import_ends(d: &Download, ok: bool) {
    let mut plan = lock_plan(d);
    if let Some(step) = plan.steps.iter_mut().find(|s| s.kind == "import") {
        step.state = if ok { "done" } else { "failed" }.to_owned();
        if ok {
            step.done_bytes = step.total_bytes;
        }
    }
}

/// The step under way, from 1: the first not done, else the last.
fn current_step(steps: &[PackageJobStep]) -> u32 {
    let at = steps.iter().position(|s| s.state != "done").map_or(steps.len(), |i| i + 1);
    u32::try_from(at).unwrap_or(u32::MAX)
}

/// The share done, each step counting alike and the one under way by its bytes; 100 only when every step is done.
fn percent_done(steps: &[PackageJobStep]) -> u8 {
    if steps.is_empty() {
        return 0;
    }
    if steps.iter().all(|s| s.state == "done") {
        return 100;
    }
    let mut thousandths: u64 = 0;
    for s in steps {
        thousandths += match s.state.as_str() {
            "done" => 1000,
            "active" if s.total_bytes > 0 => s.done_bytes.min(s.total_bytes).saturating_mul(1000) / s.total_bytes,
            _ => 0,
        };
    }
    let share = thousandths / 10 / steps.len() as u64;
    u8::try_from(share.min(99)).unwrap_or(99)
}

/// What `packages.job` shows of an install's plan: the steps, the active one's bytes so far, and where it is.
fn show_plan(job: &mut PackageJob, d: &Download, paused: bool) {
    let plan = lock_plan(d);
    if plan.steps.is_empty() {
        return;
    }
    let here = d.here.load(Ordering::Relaxed);
    job.title.clone_from(&plan.title);
    job.steps.clone_from(&plan.steps);
    for s in job.steps.iter_mut().filter(|s| s.state == "active" && s.kind == "package") {
        let got = here.saturating_sub(plan.base);
        s.done_bytes = if s.total_bytes > 0 { got.min(s.total_bytes) } else { got };
    }
    job.total_steps = u32::try_from(job.steps.len()).unwrap_or(u32::MAX);
    job.current_step = current_step(&job.steps);
    job.percent = percent_done(&job.steps);
    job.audio_paused = paused;
}

/// The packages `needs` come to by the index alone, each not here and not planned yet, after what needs it: the order
/// they are fetched in (#986).
fn plan_needs(
    index: &Index,
    lists: &Lists,
    this_platform: &str,
    have: &[InstalledPackage],
    needs: &[(String, String)],
    seen: &mut BTreeSet<String>,
    out: &mut Vec<PackageJobStep>,
) {
    for (id, least) in needs {
        if seen.len() > 64 || seen.contains(id) || have.iter().any(|h| satisfies(h, id, least, "")) {
            continue;
        }
        let Some(p) = index.packages.iter().find(|p| &p.id == id) else { continue };
        let Some(v) = newest_version(p, least, "", lists, this_platform) else { continue };
        seen.insert(id.clone());
        out.push(PackageJobStep::package(p, v));
        plan_needs(index, lists, this_platform, have, &v.dependencies, seen, out);
    }
}

/// An archive's import step: what it holds, by its Performances and Sounds, and the file's size.
fn import_step(file: &str, manifest: &Manifest) -> PackageJobStep {
    let label = import_label(manifest.parts.iter().flat_map(|q| &q.items).map(|i| i.kind.as_str()));
    PackageJobStep { total_bytes: fs::metadata(file).map(|m| m.len()).unwrap_or(0), ..PackageJobStep::new("import", label) }
}

/// "264 Performances & 368 Sounds" of the kinds of an archive's items; "Library contents" when it has neither.
fn import_label<'a>(kinds: impl Iterator<Item = &'a str> + Clone) -> String {
    let count = |kind: &str| kinds.clone().filter(|k| *k == kind).count();
    let say = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (count("performance"), count("sound")) {
        (0, 0) => "Library contents".to_owned(),
        (p, 0) => say(p, "Performance", "Performances"),
        (0, n) => say(n, "Sound", "Sounds"),
        (p, n) => format!("{} & {}", say(p, "Performance", "Performances"), say(n, "Sound", "Sounds")),
    }
}

/// Failure starting a package job (`packages.list`, and in slice 7b `packages.install` / `addPart`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageJobError {
    Invalid(String),
    Busy(String),
    Failed(String),
}

/// What every job reads first (`Session::job_start`).
pub(super) struct JobStart {
    pub(super) trusted: Vec<String>,
    pub(super) revoked: Vec<String>,
    pub(super) known: Vec<packages::Repository>,
}

struct Staged4 {
    package: Package4,
    staged: StagedParts,
    into: PathBuf,
    optional: Vec<String>,
    /// The repository it is recorded from.
    source: String,
}

/// The archive a job installs once the packages it needs, its `parts`, are here (#892).
struct ArchiveInstall {
    file: String,
    as_library: bool,
    optional: Option<Vec<String>>,
    exact_versions: bool,
    /// Why the packages it needs that are not among them were not fetched.
    notes: Vec<String>,
}

struct PackageWorkShared {
    job: PackageJob,
    unpacked: bool,
    parts: Vec<Staged4>,
    archive: Option<ArchiveInstall>,
    models_for_in_repo: bool,
    /// The user canceled the install (`cancel_package_job`), not the session going: its downloads go too.
    canceled: bool,
}

impl PackageWorkShared {
    /// Ends a canceled install, its thread done: what it staged and downloaded is removed (RFC 0050).
    fn end_canceled(&mut self) {
        self.unpacked = false;
        for x in self.parts.drain(..) {
            let _ = fs::remove_dir_all(&x.into);
        }
        clear_downloads();
        self.job.state = "failed".to_owned();
        self.job.error = CANCELED.to_owned();
        self.job.reason = "canceled".to_owned();
    }
}

struct PackageWork {
    id: u64,
    /// An install's download; a listing's has only its `cancel`.
    download: Arc<Download>,
    install: bool,
    shared: Arc<Mutex<PackageWorkShared>>,
    accept_unsigned: bool,
    consent: BTreeMap<String, AppConsent>,
    replace: bool,
    thread: Option<JoinHandle<()>>,
    /// An install holds the audio paused until it ends (#986).
    pause: Option<super::InstallPause>,
}

impl Drop for PackageWork {
    fn drop(&mut self) {
        self.download.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut shared) = self.shared.lock() {
            for x in shared.parts.drain(..) {
                let _ = fs::remove_dir_all(&x.into);
            }
        }
    }
}

/// State held on `Session` for app install consent and the single active package job.
#[derive(Default)]
pub(super) struct State {
    pub(super) app_consent: BTreeMap<String, AppConsent>,
    pub(super) package_jobs: u64,
    /// `Download::at_once` of the jobs started from now on.
    downloads_at_once: usize,
    package_work: Option<PackageWork>,
    pub(super) preinstall_folder: PathBuf,
    pub(super) preinstall: super::Preinstall,
}

fn json_text(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) if s.len() <= 4096 && !s.contains('\0') => Ok(s.clone()),
        Some(Value::String(_)) => Err(bad("invalid string")),
        _ => Err(bad("expected string")),
    }
}

fn json_field<'a>(v: Option<&'a Value>, key: &str) -> Result<&'a Value, String> {
    match v {
        Some(Value::Object(_)) => v.and_then(|o| o.member(key)).ok_or_else(|| bad(format!("missing field {key}"))),
        _ => Err(bad("expected object")),
    }
}

fn json_array(v: Option<&Value>, limit: usize) -> Result<&[Value], String> {
    match v {
        Some(Value::Array(a)) if a.len() <= limit => Ok(a),
        Some(Value::Array(_)) => Err(bad("too many entries")),
        _ => Err(bad("expected array")),
    }
}

fn owner_file(id: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("AppOwners").join(id.to_ascii_lowercase()))
}

fn data_owner(id: &str) -> Result<(Option<(String, String)>, bool), String> {
    let file = owner_file(id)?;
    if !file.exists() {
        return Ok((None, true));
    }
    let Ok(text) = fs::read_to_string(&file) else { return Ok((None, false)) };
    let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    let (Some(who), Some(key)) = (lines.next(), lines.next()) else {
        return Ok((None, false));
    };
    Ok((Some((who.to_owned(), key.to_owned())), true))
}

fn device_name(id: &str) -> bool {
    const NAMES: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6",
        "lpt7", "lpt8", "lpt9",
    ];
    let head = id.split('.').next().unwrap_or(id).to_ascii_lowercase();
    NAMES.contains(&head.as_str())
}

fn app_case_twin(id: &str) -> Result<String, String> {
    let home = data_home()?;
    for folder in ["Apps", "AppData"] {
        let Ok(dir) = fs::read_dir(home.join(folder)) else { continue };
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let other = name.rsplit_once('@').map_or(name.as_str(), |(head, _)| head);
            if other != id && other.eq_ignore_ascii_case(id) {
                return Ok(other.to_owned());
            }
        }
    }
    Ok(String::new())
}

#[cfg(unix)]
fn set_path_writable(path: &Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        let mode = perms.mode();
        perms.set_mode(if writable { mode | 0o200 } else { mode & !0o222 });
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_path_writable(path: &Path, writable: bool) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return;
        }
        let mut perms = meta.permissions();
        perms.set_readonly(!writable);
        let _ = fs::set_permissions(path, perms);
    }
}

/// `appWritable(root, writable)`: never follows symlinks.
fn app_writable(root: &Path, writable: bool) {
    if writable {
        make_tree_writable(root);
        return;
    }
    let Ok(meta) = fs::symlink_metadata(root) else { return };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        let mut dirs = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let p = entry.path();
                let Ok(m) = fs::symlink_metadata(&p) else { continue };
                if m.file_type().is_symlink() {
                    continue;
                }
                if m.is_dir() {
                    dirs.push(p.clone());
                    stack.push(p);
                } else {
                    set_path_writable(&p, false);
                }
            }
        }
        for d in dirs.into_iter().rev() {
            set_path_writable(&d, false);
        }
    }
    set_path_writable(root, false);
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_file() {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o111);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

fn copy_recursive(from: &Path, to: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
        for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::copy(from, to).map_err(|e| format!("{}: {e}", to.display()))?;
        crate::files::versions::sync_path(to);
    } else if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = fs::read_link(from).map_err(|e| format!("{}: {e}", from.display()))?;
            std::os::unix::fs::symlink(target, to).map_err(|e| format!("{}: {e}", to.display()))?;
        }
    }
    Ok(())
}

/// `moveInto` (`performance.cpp`): rename where possible, otherwise copy recursively.
fn move_into(from: &Path, to: &Path) -> Result<(), String> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_recursive(from, to)
}

fn is_hidden_rel(rel: &Path) -> bool {
    rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
}

fn generic_rel(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// `bundleDigest` (`package.cpp:212`): SHA-256 of a regular file, or sorted `<path>\n<sha256>\n` lines.
pub(super) fn bundle_digest(build: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(build).map_err(|e| format!("{}: {e}", build.display()))?;
    if meta.is_file() {
        return info::sha256_file(build);
    }
    let mut files = Vec::new();
    let mut stack = vec![build.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = entry.path();
            let m = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if m.file_type().is_symlink() {
                return Err(format!("a link in a plugin build: {}", path.display()));
            }
            if m.is_dir() {
                stack.push(path);
            } else if m.is_file() {
                let rel = path.strip_prefix(build).map_err(|e| e.to_string())?;
                if !is_hidden_rel(rel) {
                    files.push(generic_rel(rel));
                }
            }
        }
    }
    files.sort();
    let mut lines = String::new();
    for f in files {
        let sha = info::sha256_file(&build.join(&f))?;
        lines.push_str(&f);
        lines.push('\n');
        lines.push_str(&sha);
        lines.push('\n');
    }
    Ok(oscairn_package::sha256(lines.as_bytes()))
}

#[derive(Clone, Debug, Default)]
struct PluginIdentity {
    format: String,
    id: String,
    version: String,
    name: String,
    license: String,
    opens_state_from: String,
    sound_changes: String,
    claim_key: String,
    kept: bool,
}

/// An installed plugin version's own UI, beside its `plugin.json` (RFC 0048 step 3).
pub(super) const PLUGIN_UI: &str = "ui.json";

/// The UI an installed plugin version declares: None without one, or when the file is not one (it is read as hostile).
pub(super) fn read_plugin_ui(format: &str, id: &str, version: &str) -> Option<oscairn_package::ui::Ui> {
    let bytes = read_bounded(&store_folder(format, id, version).ok()?.join(PLUGIN_UI), oscairn_package::ui::MAX_TEXT as u64).ok()?;
    oscairn_package::ui::Ui::read(&bytes, id).ok()
}

fn read_plugin_identity(folder: &Path) -> PluginIdentity {
    let parse = || -> Result<PluginIdentity, String> {
        let bytes = read_bounded(&folder.join("plugin.json"), 64 * 1024)?;
        let doc = json::parse(&bytes).ok_or_else(|| "invalid JSON".to_owned())?;
        let mut p = PluginIdentity {
            format: json_text(Some(json_field(Some(&doc), "format")?))?,
            id: json_text(Some(json_field(Some(&doc), "id")?))?,
            version: json_text(Some(json_field(Some(&doc), "version")?))?,
            name: json_text(Some(json_field(Some(&doc), "name")?))?,
            license: json_text(Some(json_field(Some(&doc), "license")?))?,
            ..PluginIdentity::default()
        };
        if let Some(Value::String(_)) = doc.member("opensStateFrom") {
            p.opens_state_from = json_text(doc.member("opensStateFrom"))?;
            p.claim_key = json_text(Some(json_field(Some(&doc), "claimKey")?))?;
            if let Some(Value::String(_)) = doc.member("soundChanges") {
                p.sound_changes = json_text(doc.member("soundChanges"))?;
            }
        }
        p.kept = matches!(doc.member("kept"), Some(Value::Bool(true)));
        Ok(p)
    };
    parse().unwrap_or_default()
}

fn write_plugin_identity(folder: &Path, p: &PluginIdentity) -> Result<(), String> {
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
    let text = format!(
        r#"{{"format":{},"id":{},"version":{},"name":{},"license":{}{claim}{kept}}}"#,
        quote(&p.format),
        quote(&p.id),
        quote(&p.version),
        quote(&p.name),
        quote(&p.license),
    );
    write_atomically(&folder.join("plugin.json"), &format!("{text}\n"))
}

fn format_estimate_cpu(cpu: f64) -> String {
    // Matches C's `%.6g` closely for non-negative estimates.
    let s = format!("{cpu:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Parameters for `store_build` (`performance.cpp:387`), including `Layouts/` preservation (#753)
/// and UI module preservation (`ui/<platform>/`, RFC 0048 step 7, #397).
pub(super) struct StoreBuild<'a> {
    pub(super) format: &'a str,
    pub(super) id: &'a str,
    pub(super) version: &'a str,
    pub(super) name: &'a str,
    pub(super) for_platform: &'a str,
    pub(super) build: &'a Path,
    pub(super) signatures: &'a [Signature],
    pub(super) move_files: bool,
    pub(super) license: &'a str,
    pub(super) cpu: f64,
    pub(super) memory: u64,
    /// Optional `ui/<platform>` folder inside the build part to copy beside the bundle.
    pub(super) ui_dir: Option<&'a Path>,
    /// Optional declared UI module path (relative to the build folder, e.g. `ui/<platform>/my-ui`)
    /// whose executable bit is set on Unix after installing.
    pub(super) ui_exec: Option<&'a str>,
}

/// `storeBuild` (`performance.cpp:387`): put one platform's build into the store atomically,
/// preserving a sibling `Layouts/` directory (#753) and UI module folder (`ui/<platform>/`, #397).
pub(super) fn store_build(b: &StoreBuild<'_>) -> Result<(), String> {
    let folder = store_folder(b.format, b.id, b.version)?;
    store_build_in(&folder, b)
}

fn store_build_in(folder: &Path, b: &StoreBuild<'_>) -> Result<(), String> {
    fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut identity = read_plugin_identity(folder);
    if identity.id != b.id || identity.version != b.version || identity.format != b.format {
        identity = PluginIdentity::default();
    }
    identity.format = b.format.to_owned();
    identity.id = b.id.to_owned();
    identity.version = b.version.to_owned();
    identity.name = b.name.to_owned();
    if !b.license.is_empty() {
        identity.license = b.license.to_owned();
    }
    write_plugin_identity(folder, &identity)?;
    let partial = folder.join(format!(".{}.partial", b.for_platform));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
    let fname = b.build.file_name().ok_or_else(|| "invalid build path".to_owned())?;
    let dest = partial.join(fname);
    if b.move_files {
        move_into(b.build, &dest)?;
    } else {
        copy_recursive(b.build, &dest)?;
    }
    // Preserve sibling Layouts/ directory (#753); never follow a symlink.
    if let Some(parent) = b.build.parent() {
        let layouts = parent.join("Layouts");
        if fs::symlink_metadata(&layouts).is_ok_and(|m| m.file_type().is_dir()) {
            let layouts_dest = partial.join("Layouts");
            if b.move_files {
                move_into(&layouts, &layouts_dest)?;
            } else {
                copy_recursive(&layouts, &layouts_dest)?;
            }
        }
    }
    // Preserve this platform's UI module folder (`ui/<platform>/`) beside the bundle (#397); never follow a symlink.
    if let Some(ui_src) = b.ui_dir {
        if fs::symlink_metadata(ui_src).is_ok_and(|m| m.file_type().is_dir()) {
            let ui_dest = partial.join("ui").join(b.for_platform);
            if let Some(parent) = ui_dest.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            if b.move_files {
                move_into(ui_src, &ui_dest)?;
            } else {
                copy_recursive(ui_src, &ui_dest)?;
            }
            #[cfg(unix)]
            if let Some(rel) = b.ui_exec {
                use std::os::unix::fs::PermissionsExt;
                use std::path::Component;
                let rel_path = Path::new(rel);
                if rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
                    let exec_path = partial.join(rel_path);
                    if exec_path.starts_with(&ui_dest)
                        && fs::symlink_metadata(&exec_path).is_ok_and(|m| m.file_type().is_file())
                    {
                        let mut perms = fs::metadata(&exec_path).map_err(|e| format!("{}: {e}", exec_path.display()))?.permissions();
                        let mode = perms.mode();
                        if mode & 0o111 == 0 {
                            perms.set_mode(mode | ((mode & 0o444) >> 2));
                            fs::set_permissions(&exec_path, perms).map_err(|e| format!("{}: {e}", exec_path.display()))?;
                        }
                    }
                }
            }
        }
    }
    if !b.signatures.is_empty() {
        let sig_name = format!("{}.sig", fname.to_string_lossy());
        write_signatures(&partial.join(sig_name), b.signatures)?;
    }
    if b.cpu > 0.0 || b.memory > 0 {
        let est = format!("{{\"cpu\":{},\"memory\":{}}}\n", format_estimate_cpu(b.cpu), b.memory);
        write_atomically(&partial.join("estimate.json"), &est)?;
    }
    crate::files::versions::install_folder(&partial, &folder.join(b.for_platform))
}

fn stored_signed_by(format: &str, id: &str, version: &str, public_key: &str) -> bool {
    let Ok(builds) = stored_builds(format, id, version) else { return false };
    builds.values().any(|p| {
        let sig_path = PathBuf::from(format!("{}.sig", p.to_string_lossy()));
        read_signatures(&sig_path).is_ok_and(|list| list.iter().any(|s| s.key == public_key))
    })
}

/// `verifiedHeldBuilds` (`performance.cpp:3539`, `#745`): verified plugins belonging to a held
/// build part matching `part`'s full identity, listing and builds: another plugin ID's identical
/// build has the same listing, and is not this one (`#585`).
pub(super) fn verified_held_builds(records: &[Recorded], part: &Part) -> Vec<PluginKey> {
    if part.kind != Kind::Build {
        return Vec::new();
    }
    for r in records {
        if r.package.other_build {
            continue;
        }
        for (i, q) in r.package.parts.iter().enumerate() {
            let Some(listing) = r.listings.get(i) else { break };
            if q.kind != "build" || q.id != part.id || q.version != part.version || q.platform != part.platform || listing != &part.listing {
                continue;
            }
            let builds = r.part_builds.get(i).filter(|b| !b.is_empty()).unwrap_or(&r.plugins);
            if !builds.is_empty() && part.holds_builds(builds) && builds.iter().all(|(f, id, v)| stored_plugin(f, id, v).ok().flatten().is_some()) {
                return builds.clone();
            }
        }
    }
    Vec::new()
}

fn kind_from_name(name: &str) -> Option<Kind> {
    match name {
        "build" => Some(Kind::Build),
        "assets" => Some(Kind::Assets),
        "library" => Some(Kind::Library),
        "licenses" => Some(Kind::Licenses),
        "app" => Some(Kind::App),
        _ => None,
    }
}

fn signer_file(id: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("AssetLibraries").join(id).join(".signer"))
}

fn recorded_owner(all: &[Recorded], kind: &str, id: &str) -> (String, String) {
    let part_kind = if kind == "asset" { "assets" } else { "library" };
    for r in all {
        if r.package.other_build && r.package.signers.is_empty() {
            continue;
        }
        let signer = r.package.signers.first().map_or("unsigned", String::as_str).to_owned();
        if r.package.kind == kind && r.package.id == id {
            return (signer, r.package.version.clone());
        }
        for q in &r.package.parts {
            if q.kind == part_kind && q.id == id {
                return (signer, q.version.clone());
            }
        }
    }
    (String::new(), String::new())
}

fn recorded_listing(all: &[Recorded], kind: &str, id: &str, version: &str) -> String {
    for r in all {
        for (i, q) in r.package.parts.iter().enumerate() {
            let Some(listing) = r.listings.get(i) else { break };
            if q.kind == kind && q.id == id && q.version == version && !listing.is_empty() {
                return listing.clone();
            }
        }
    }
    String::new()
}

fn library_owner(kind: &str, id: &str, libraries_dir: &Path, assets_dir: &Path) -> Result<(String, String), String> {
    let file = if kind == "asset" { signer_file(id)? } else { libraries_dir.join(id).join("signer") };
    if let Ok(text) = fs::read_to_string(&file) {
        let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
        let owner = lines.next().unwrap_or("").to_owned();
        let here = lines.next().unwrap_or("").to_owned();
        if !owner.is_empty() {
            return Ok((owner, here));
        }
    }
    let missing = if kind == "asset" {
        asset_library_version(assets_dir, id).is_empty()
    } else {
        !file.parent().is_some_and(Path::is_dir)
    };
    if missing {
        return Ok((String::new(), String::new()));
    }
    let (mut owner, here) = {
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        recorded_owner(&read_recorded()?.0, kind, id)
    };
    if owner.is_empty() {
        owner = "unsigned".to_owned();
    }
    let content = if kind == "asset" { format!("{owner}\n") } else { format!("{owner}\n{here}\n") };
    write_atomically(&file, &content)?;
    Ok((owner, here))
}

fn owner_conflict(kind: &str, id: &str, version: &str, signer: &str, chosen: bool, libraries_dir: &Path, assets_dir: &Path) -> Result<String, String> {
    let (owner, mut here) = library_owner(kind, id, libraries_dir, assets_dir)?;
    if kind == "asset" {
        here = asset_library_version(assets_dir, id);
    }
    let what = format!("{}{id}", if kind == "asset" { "the asset library " } else { "the library " });
    if owner == "unsigned" && signer != owner && !chosen {
        return Ok(format!("{what} is installed here unsigned; a signed package replaces it only when you choose to replace it"));
    }
    if !owner.is_empty() && owner != signer && owner != "unsigned" {
        return Ok(format!("{what} is installed here from the key {owner}; this package is signed by {signer}, another publisher"));
    }
    if !chosen && !version.is_empty() && !here.is_empty() && repository::older(version, &here) {
        return Ok(format!("{what} {here} here is newer than this package's {version}"));
    }
    Ok(String::new())
}

/// #854: a repository's package belongs to the key that signed it, as a library does (`owner_conflict`). Another key's
/// package of its ID, or an unsigned one, would replace the record and with it who may update the package, so it is
/// refused until the installed one is removed. A record from a file is held to no one: an export has the same ID
/// whoever exports and signs it. Nor is one with no signer (another build kept, or older than recorded signers).
fn record_conflict(all: &[Recorded], id: &str, signer: &str) -> String {
    let Some((r, owner)) = all.iter().filter(|r| r.package.id == id && !r.package.repository.is_empty()).find_map(|r| Some((r, r.package.signers.first()?))) else {
        return String::new();
    };
    if owner == signer {
        return String::new();
    }
    let theirs = if signer == "unsigned" { "unsigned".to_owned() } else { format!("signed by {signer}, another publisher") };
    format!("the package {id} is installed here from {} from the key {owner}; this package is {theirs}. Remove the installed package first to install this one", r.package.repository)
}

fn owner_kept(kind: &str, id: &str, version: &str, signer: &str, libraries_dir: &Path) -> Result<(), String> {
    if kind == "asset" {
        write_atomically(&signer_file(id)?, &format!("{signer}\n"))
    } else {
        let file = libraries_dir.join(id).join("signer");
        let mut here = version.to_owned();
        if here.is_empty() {
            if let Ok(text) = fs::read_to_string(&file) {
                here = text.split('\n').nth(1).unwrap_or("").strip_suffix('\r').unwrap_or("").to_owned();
            }
        }
        write_atomically(&file, &format!("{signer}\n{here}\n"))
    }
}

fn pkg_bad(why: impl AsRef<str>) -> String {
    format!("not a usable Oscairn package: {}", why.as_ref())
}

struct StagedLibrary {
    part_idx: usize,
    root: PathBuf,
    files: BTreeMap<String, String>,
    types: Vec<ItemType>,
    type_manifests: BTreeMap<String, Vec<u8>>,
}

struct StagedAsset {
    part_idx: usize,
    root: PathBuf,
    licenses: Option<PathBuf>,
    files: Vec<(String, String)>,
}

struct StagedBuildEntry {
    platform: String,
    part_listing: String,
    path: String,
    sha256: String,
    signatures: Vec<Signature>,
    cpu: f64,
    memory: u64,
    license: String,
    source_url: String,
    source_revision: String,
}

struct StagedPlugin {
    format: String,
    id: String,
    version: String,
    name: String,
    opens_state_from: String,
    sound_changes: String,
    /// Its own UI as the manifest declares it, kept beside `plugin.json` as `ui.json` (RFC 0048 step 3).
    ui: Option<oscairn_package::ui::Ui>,
    builds: Vec<StagedBuildEntry>,
}

struct StagedPlugins {
    into: PathBuf,
    plugins: Vec<StagedPlugin>,
}

#[derive(Default)]
struct StagedParts {
    libraries: Vec<StagedLibrary>,
    assets: Vec<StagedAsset>,
    plugins: Option<StagedPlugins>,
}

const MAX_ITEMS_PER_PART: usize = 65_536;
const MAX_DORMANT_PATH_DEPTH: usize = 8;
const MAX_DORMANT_ITEM_FILES: usize = 1024;
const MAX_DORMANT_FILE_BYTES: u64 = 64 << 20;

fn validate_library_part(p4: &Package4, part: &Part, root: &Path, listing_files: &[(String, String)], known_types: &[ItemType]) -> Result<StagedLibrary, String> {
    if part.items.len() > MAX_ITEMS_PER_PART {
        return Err(pkg_bad("a library part lists more than 65,536 items"));
    }
    let mut declared = Vec::new();
    let mut declared_manifests = BTreeMap::new();
    for (path, _sha) in listing_files {
        let Some(rest) = path.strip_prefix("Types/") else { continue };
        let Some((owner, tail)) = rest.split_once('/') else {
            return Err(pkg_bad(format!("an item type that is not Types/<package ID>/<file>.json: {path}")));
        };
        if tail.contains('/') || !plain_id(owner) || !path.ends_with(".json") {
            return Err(pkg_bad(format!("an item type that is not Types/<package ID>/<file>.json: {path}")));
        }
        let bytes = read_bounded(&root.join(path), 64 * 1024).map_err(pkg_bad)?;
        let t = item_types::read_declared_type(known_types, &bytes, owner).map_err(pkg_bad)?;
        if declared.iter().any(|d: &ItemType| d.id == t.id || d.folder.eq_ignore_ascii_case(&t.folder)) {
            return Err(pkg_bad(format!("two item types with one ID or folder: {}", t.id)));
        }
        for known in known_types {
            if (known.id == t.id && known.owner != owner) || (known.id != t.id && known.folder.eq_ignore_ascii_case(&t.folder)) {
                return Err(pkg_bad(format!("the item type {} is another package's here, or takes another type's folder ({})", t.id, known.id)));
            }
        }
        // A type under another package's ID (an export carries its items' types) is taken only where it is not here:
        // it never replaces the one its owner installed, which the items then use.
        if owner != p4.manifest.id && known_types.iter().any(|k| k.id == t.id) {
            continue;
        }
        let id = t.id.clone();
        declared.push(t);
        declared_manifests.insert(id, bytes);
    }
    let mut all_types: Vec<ItemType> = known_types.to_vec();
    all_types.extend(declared.iter().cloned());

    let mut folders: BTreeSet<String> = ["Types", "Assets"].iter().map(|s| (*s).to_owned()).collect();
    let mut kept: BTreeMap<String, String> = BTreeMap::new();
    for t in &all_types {
        folders.insert(t.folder.clone());
        if !t.handler.is_empty() {
            if let Some(ext) = t.extensions.first() {
                kept.insert(t.folder.clone(), ext.clone());
            }
        }
    }
    // RFC 0052: items of a type not installed yet (dormant) live under `Items/<kind>/<leaf>` and
    // are accepted under strict path, depth, file-count and per-file size limits.
    let mut dormant_paths: BTreeSet<String> = BTreeSet::new();
    for item in &part.items {
        if item_types::item_type(&all_types, &item.kind).is_some() {
            continue;
        }
        let Some(rest) = item.path.strip_prefix("Items/") else {
            return Err(pkg_bad(format!("an item's path is wrong: {}", item.path)));
        };
        let Some((kind_dir, leaf)) = rest.split_once('/') else {
            return Err(pkg_bad(format!("an item's path is wrong: {}", item.path)));
        };
        if kind_dir != item.kind || leaf.is_empty() || leaf.contains('/') || reserved_name(leaf) {
            return Err(pkg_bad(format!("an item's path is wrong: {}", item.path)));
        }
        let folder_key = format!("Items/{kind_dir}");
        if folders.contains(&folder_key) {
            return Err(pkg_bad(format!("an item's folder is reserved or belongs to another type: {}", item.path)));
        }
        dormant_paths.insert(item.path.clone());
    }
    let folder_of = |path: &str| -> Option<String> {
        let (top, rest) = path.split_once('/')?;
        if folders.contains(top) {
            return Some(top.to_owned());
        }
        if top == "Items" {
            let (type_id, _) = rest.split_once('/')?;
            let key = format!("Items/{type_id}");
            if folders.contains(&key) {
                return Some(key);
            }
        }
        None
    };
    let mut dormant_file_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut files = BTreeMap::new();
    for (path, sha) in listing_files {
        let matched_folder = folder_of(path);
        if matched_folder.is_none() {
            let item_prefix = path
                .strip_prefix("Items/")
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(k, r)| r.split_once('/').map(|(b, _)| format!("Items/{k}/{b}")));
            let Some(prefix) = item_prefix.filter(|p| dormant_paths.contains(p)) else {
                let needs: Vec<String> = p4.manifest.dependencies.iter().map(|d| format!("{} {}", d.id, wanted_versions(&d.version, &d.max_version))).collect();
                let tail = if needs.is_empty() {
                    String::new()
                } else {
                    format!("; it needs the packages {}, which may declare it", needs.join(", "))
                };
                return Err(pkg_bad(format!("a file in a folder of no item type this device knows: {path}{tail}")));
            };
            let mut depth = 0usize;
            for comp in path.split('/') {
                depth += 1;
                if reserved_name(comp) {
                    return Err(pkg_bad(format!("a dormant item file has a reserved name: {path}")));
                }
            }
            if depth > MAX_DORMANT_PATH_DEPTH {
                return Err(pkg_bad(format!("a dormant item file exceeds the path depth limit: {path}")));
            }
            let count = dormant_file_counts.entry(prefix.clone()).or_insert(0);
            *count += 1;
            if *count > MAX_DORMANT_ITEM_FILES {
                return Err(pkg_bad(format!("a dormant item holds too many files: {prefix}")));
            }
            let size = fs::metadata(root.join(path)).map(|m| m.len()).unwrap_or(u64::MAX);
            if size > MAX_DORMANT_FILE_BYTES {
                return Err(pkg_bad(format!("a dormant item file exceeds the size limit: {path}")));
            }
        }
        if let Some((folder, ext)) = matched_folder.as_deref().and_then(|f| kept.get(f).map(|e| (f, e))) {
            let file = path.strip_prefix(&format!("{folder}/")).unwrap_or("");
            let valid = file.len() == 64 + ext.len()
                && file.ends_with(ext.as_str())
                && file.get(..64).is_some_and(|h| h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            if !valid {
                return Err(pkg_bad(format!("a file in {folder}/ that is not <id>{ext}: {path}")));
            }
        }
        files.insert(path.clone(), sha.clone());
    }
    let mut ids = BTreeSet::new();
    for item in &part.items {
        if !plain_id(&item.id) || !ids.insert(item.id.clone()) {
            return Err(pkg_bad(format!("an item's kind or ID is wrong: {}", item.path)));
        }
        let Some(t) = item_types::item_type(&all_types, &item.kind) else {
            let Some(doc) = info::dormant_document(&root.join(&item.path), &item.id) else {
                return Err(pkg_bad(format!("a dormant item has no valid document matching its ID: {}", item.path)));
            };
            if !item.signatures.is_empty() {
                let hash = info::content_hash_file(&doc).map_err(|_| pkg_bad(format!("a signed item without its info: {}", item.path)))?;
                let msg = item_message(&hash);
                for s in &item.signatures {
                    if !verify(s, &msg) {
                        return Err(pkg_bad(format!("an item's signature does not verify: {}", item.path)));
                    }
                }
            }
            continue;
        };
        if t.kind() != item.kind || !t.indexed() {
            return Err(pkg_bad(format!("an item's kind or ID is wrong: {}", item.path)));
        }
        let Some(leaf) = item.path.strip_prefix(&format!("{}/", t.folder)) else {
            return Err(pkg_bad(format!("an item is not in its part: {}", item.path)));
        };
        let doc_rel = format!("{}/{}", item.path, t.document);
        if leaf.is_empty() || leaf.contains('/') || !files.contains_key(&doc_rel) {
            return Err(pkg_bad(format!("an item is not in its part: {}", item.path)));
        }
        if !item.signatures.is_empty() {
            let hash = info::content_hash_file(&root.join(&doc_rel)).map_err(|_| pkg_bad(format!("a signed item without its info: {}", item.path)))?;
            let msg = item_message(&hash);
            for s in &item.signatures {
                if !verify(s, &msg) {
                    return Err(pkg_bad(format!("an item's signature does not verify: {}", item.path)));
                }
            }
        }
    }
    for item in &part.items {
        if item.kind != "setlist" {
            continue;
        }
        let file = root.join(&item.path).join("setlist.json");
        let bytes = read_bounded(&file, 1 << 20).map_err(|_| pkg_bad(format!("a setlist larger than 1 MiB: {}", item.path)))?;
        let sl = setlist::read_setlist(&bytes, &all_types).map_err(|e| pkg_bad(format!("the setlist {} cannot be read: {e}", item.path)))?;
        for pid in setlist::setlist_performances(&sl) {
            if !part.items.iter().any(|i| i.kind == "performance" && i.id == pid) {
                return Err(pkg_bad(format!("the setlist {} names a Performance its part does not hold: {pid}", item.name)));
            }
        }
    }
    Ok(StagedLibrary { part_idx: 0, root: root.to_path_buf(), files, types: declared, type_manifests: declared_manifests })
}

fn known_types() -> Result<Vec<ItemType>, String> {
    open_library().map(|l| l.types).map_err(pkg_bad)
}

/// Adds the types a staged package declares to those known, for what goes in after it.
fn declare(types: &mut Vec<ItemType>, staged: &StagedParts) {
    for t in staged.libraries.iter().flat_map(|l| &l.types) {
        types.retain(|k| k.id != t.id);
        types.push(t.clone());
    }
}

fn stage_parts(p: &Package4, into: &Path, this_platform_only: bool, known_types: &[ItemType]) -> Result<StagedParts, String> {
    let mut out = StagedParts::default();
    let licenses = p
        .manifest
        .parts
        .iter()
        .zip(&p.parts)
        .find_map(|(part, state)| match (part.kind, state) {
            (Kind::Licenses, PartState::Read { root, .. }) => Some(root.clone()),
            _ => None,
        });
    let mut required = BTreeSet::new();
    let mut optional_only = BTreeSet::new();
    for part in &p.manifest.parts {
        if part.kind == Kind::Library && !part.optional {
            for i in &part.items {
                required.insert(i.id.clone());
            }
        }
    }
    for part in &p.manifest.parts {
        if part.kind == Kind::Library && part.optional {
            for i in &part.items {
                if !required.contains(&i.id) {
                    optional_only.insert(i.id.clone());
                }
            }
        }
    }
    let this_platform = platform();
    for (idx, (part, state)) in p.manifest.parts.iter().zip(&p.parts).enumerate() {
        let PartState::Read { listing, root } = state else { continue };
        let listing_files: Vec<(String, String)> = listing.files.iter().map(|f| (f.path.clone(), f.sha256.clone())).collect();
        match part.kind {
            Kind::Library => {
                let mut lib = validate_library_part(p, part, root, &listing_files, known_types)?;
                lib.part_idx = idx;
                if !part.optional && !optional_only.is_empty() {
                    for i in &part.items {
                        if i.kind != "performance" {
                            continue;
                        }
                        let document = root.join(&i.path).join("performance.json");
                        if document.is_file() {
                            let bytes = read_bounded(&document, 4 * 1024 * 1024)?;
                            let doc = String::from_utf8_lossy(&bytes);
                            for oid in &optional_only {
                                let needle = format!("\"sound\":{}", quote(oid));
                                if doc.contains(&needle) {
                                    return Err(pkg_bad(format!(
                                        "the required library {} has {}, which needs {oid} from an optional part",
                                        part.id, i.name
                                    )));
                                }
                            }
                        }
                    }
                }
                out.libraries.push(lib);
            }
            Kind::Assets => {
                let asset_dir = into.join(format!(".assets-{}", part.listing));
                fs::create_dir_all(&asset_dir).map_err(|e| format!("{}: {e}", asset_dir.display()))?;
                fs::rename(root, asset_dir.join("Assets")).map_err(|e| format!("{}: {e}", root.display()))?;
                let inner_lic = asset_dir.join("Assets").join("Licenses");
                let staged_lic = asset_dir.join("Licenses");
                let lic_out = if inner_lic.is_dir() {
                    fs::rename(&inner_lic, &staged_lic).map_err(|e| format!("{}: {e}", inner_lic.display()))?;
                    Some(staged_lic)
                } else if let Some(ref l) = licenses {
                    copy_recursive(l, &staged_lic)?;
                    Some(staged_lic)
                } else {
                    None
                };
                let files: Vec<(String, String)> = listing_files.into_iter().filter(|(f, _)| !f.starts_with("Licenses/")).collect();
                out.assets.push(StagedAsset { part_idx: idx, root: asset_dir, licenses: lic_out, files });
            }
            Kind::Build if !this_platform_only || part.platform == this_platform => {
                let plugins = match out.plugins.as_mut() {
                    Some(existing) => existing,
                    None => {
                        let builds_dir = into.join(".builds");
                        fs::create_dir_all(&builds_dir).map_err(|e| format!("{}: {e}", builds_dir.display()))?;
                        if let Some(ref l) = licenses {
                            copy_recursive(l, &builds_dir.join("Licenses"))?;
                        }
                        out.plugins.insert(StagedPlugins { into: builds_dir, plugins: Vec::new() })
                    }
                };
                fs::rename(root, plugins.into.join(&part.listing)).map_err(|e| format!("{}: {e}", root.display()))?;
                for b in &part.builds {
                    let pos = plugins.plugins.iter().position(|q| q.format == b.format && q.id == b.id && q.version == b.version);
                    let target = if let Some(i) = pos {
                        plugins.plugins.get_mut(i)
                    } else {
                        let Some(m) = p.manifest.plugins.iter().find(|q| q.format == b.format && q.id == b.id && q.version == b.version) else {
                            return Err(pkg_bad(format!("a build of a plugin it does not list: {}", b.id)));
                        };
                        plugins.plugins.push(StagedPlugin {
                            format: m.format.clone(),
                            id: m.id.clone(),
                            version: m.version.clone(),
                            name: m.name.clone(),
                            opens_state_from: m.opens_state_from.clone(),
                            sound_changes: m.sound_changes.clone(),
                            ui: m.ui.clone(),
                            builds: Vec::new(),
                        });
                        plugins.plugins.last_mut()
                    };
                    if let Some(t) = target {
                        t.builds.push(StagedBuildEntry {
                            platform: part.platform.clone(),
                            part_listing: part.listing.clone(),
                            path: format!("{}/{}", part.listing, b.path),
                            sha256: b.sha256.clone(),
                            signatures: b.signatures.clone(),
                            cpu: b.cpu,
                            memory: b.memory,
                            license: part.license.clone(),
                            source_url: part.source_url.clone(),
                            source_revision: part.source_revision.clone(),
                        });
                    }
                }
            }
            Kind::Build | Kind::Licenses | Kind::App => {}
        }
    }
    crate::files::versions::sync_tree(into); // on the drive before any of it is moved to where it is installed
    Ok(out)
}

fn manifest_json_v3_for_library(p4: &Package4, part: &Part, files: &BTreeMap<String, String>) -> String {
    let items: Vec<String> = part
        .items
        .iter()
        .map(|i| {
            let sigs: Vec<String> = i.signatures.iter().map(signing::json).collect();
            format!(
                r#"{{"kind":{},"id":{},"name":{},"path":{},"signatures":[{}]}}"#,
                quote(&i.kind),
                quote(&i.id),
                quote(&i.name),
                quote(&i.path),
                sigs.join(","),
            )
        })
        .collect();
    let files_json: Vec<String> = files.iter().map(|(k, v)| format!("{}:{}", quote(k), quote(v))).collect();
    let source = if p4.manifest.source_url.is_empty() {
        "null".to_owned()
    } else {
        format!(r#"{{"url":{},"revision":{}}}"#, quote(&p4.manifest.source_url), quote(&p4.manifest.source_revision))
    };
    format!(
        "{{\"format\":\"oscairn.library\",\"version\":3,\"id\":{},\"name\":{},\"kind\":\"library\",\"license\":{},\"source\":{source},\"items\":[{}],\"plugins\":[],\"assets\":null,\"dependencies\":{{\"assets\":[]}},\"files\":{{{}}}}}\n",
        quote(&part.id),
        quote(&part.name),
        quote(&p4.manifest.license),
        items.join(","),
        files_json.join(","),
    )
}

fn install_asset_library(id: &str, version: &str, files: &[(String, String)], src_assets: &Path, license: &str, dependency: bool, licenses: Option<&Path>) -> Result<(), String> {
    let folder = data_home()?.join("AssetLibraries").join(id);
    let partial = folder.join(format!(".{version}.partial"));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
    // Each file once in the store by its hash, read-only, and the tree links to it.
    let store = assets_root()?.join("store");
    fs::create_dir_all(&store).map_err(|e| format!("{}: {e}", store.display()))?;
    for (rel, sha) in files {
        let kept = store.join(sha);
        if !kept.exists() {
            let incoming = store.join(format!(".{sha}.{}.partial", fresh_id()));
            move_into(&src_assets.join(rel), &incoming)?;
            set_path_writable(&incoming, false);
            fs::rename(&incoming, &kept).map_err(|e| format!("{}: {e}", kept.display()))?;
        }
        let to = partial.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        if fs::hard_link(&kept, &to).is_err() {
            fs::copy(&kept, &to).map_err(|e| format!("{}: {e}", to.display()))?; // another file system: a copy, as read-only
        }
    }
    let mut old = Vec::new();
    if let Ok(dir) = fs::read_dir(&folder) {
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() && !name.starts_with('.') {
                old.push(entry.path());
            }
        }
    }
    crate::files::versions::sync_tree(&partial);
    // The old one waits aside until the new one is in its place: a cut between leaves it for `settle_installs`.
    let mut going = Vec::new();
    for o in old {
        if let Some(name) = o.file_name().map(|n| n.to_string_lossy().into_owned()) {
            let g = folder.join(format!(".{name}.old"));
            let _ = fs::remove_dir_all(&g);
            if fs::rename(&o, &g).is_ok() {
                going.push((o, g));
            }
        }
    }
    if let Err(e) = fs::rename(&partial, folder.join(version)) {
        for (o, g) in going {
            let _ = fs::rename(g, o);
        }
        return Err(format!("{}: {e}", folder.display()));
    }
    crate::files::versions::sync_path(&folder);
    for (_, g) in going {
        let _ = fs::remove_dir_all(g);
    }
    let mut dep = dependency;
    if dep {
        if let Ok(text) = fs::read_to_string(folder.join(".terms")) {
            if let Some(line) = text.lines().next() {
                if line.split('\t').skip(1).last() == Some("0") {
                    dep = false;
                }
            }
        }
    }
    if license.contains('\t') || license.contains('\n') || license.contains('\r') {
        return Err("license contains tabs or line breaks".to_owned());
    }
    write_atomically(&folder.join(".terms"), &format!("{license}\t{}\n", if dep { "1" } else { "0" }))?;
    let lic_dest = folder.join(".licenses");
    let _ = fs::remove_dir_all(&lic_dest);
    if let Some(src) = licenses.filter(|p| p.is_dir()) {
        copy_recursive(src, &lic_dest)?;
    }
    Ok(())
}

fn fresh_id() -> String {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{}-{nanos}-{seq}", std::process::id());
    oscairn_package::sha256(seed.as_bytes()).get(..16).unwrap_or(&seed).to_owned() // 16 hex digits, as library.cpp's randomId
}

fn as_listed(item: &Item, folder: &Path, files: &BTreeMap<String, String>) -> bool {
    let prefix = format!("{}/", item.path);
    let mut listed = BTreeMap::new();
    for (k, v) in files {
        if k.starts_with(&prefix) {
            listed.insert(k.clone(), v.clone());
        }
    }
    let mut there = BTreeMap::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { return false };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(rel_sub) = path.strip_prefix(folder) else { return false };
            let rel = format!("{}/{}", item.path, generic_rel(rel_sub));
            if rel.contains("/.") {
                continue;
            }
            let Ok(m) = fs::symlink_metadata(&path) else { return false };
            if m.file_type().is_symlink() {
                return false;
            }
            if m.is_dir() {
                stack.push(path);
            } else if m.is_file() {
                let Ok(sha) = info::sha256_file(&path) else { return false };
                there.insert(rel, sha);
            }
        }
    }
    there == listed
}

/// OSCAIRN_INSTALL_FAULT (for tests) names a point of an install that fails; "cut <point>" ends the process there.
pub(super) fn inject_fault(done: &str) -> Result<(), String> {
    match std::env::var("OSCAIRN_INSTALL_FAULT") {
        Ok(f) if f == done => Err(format!("a failure injected after the {done}")),
        Ok(f) if f.strip_prefix("cut ") == Some(done) => crate::sys::exit_now(86),
        _ => Ok(()),
    }
}

fn is_safe_relative_exec(rel: &Path) -> bool {
    use std::path::Component;
    !rel.as_os_str().is_empty()
        && rel.is_relative()
        && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

fn add_installed(out: &mut Installed, i: Installed) {
    out.added = out.added.saturating_add(i.added);
    out.skipped = out.skipped.saturating_add(i.skipped);
    out.other_build = out.other_build || i.other_build;
    out.notes.extend(i.notes);
    out.code.extend(i.code);
    out.missing_items.extend(i.missing_items);
}

/// A dependency's wanted versions in words: `1.0.0 or later`, or `1.0.0 to 1.9.0` with a newest.
fn wanted_versions(least: &str, newest: &str) -> String {
    if newest.is_empty() {
        format!("{least} or later")
    } else {
        format!("{least} to {newest}")
    }
}

/// Refused when this Oscairn is outside the package's `requiresOscairn` (#976), before anything is staged or written.
fn check_host(m: &Manifest) -> Result<(), String> {
    match m.requires_oscairn.as_ref().and_then(|r| r.refusal(OSCAIRN_VERSION)) {
        Some(why) => Err(refuse(format!("{} {}: {why}", m.id, m.release))),
        None => Ok(()),
    }
}

/// Whether `version` is at `least` or later and, with a `newest`, not past it; empty `least` or `version` counts as any.
fn in_range(version: &str, least: &str, newest: &str) -> bool {
    version.is_empty() || ((least.is_empty() || !repository::older(version, least)) && (newest.is_empty() || !repository::older(newest, version)))
}

fn package_installed(id: &str, min_version: &str, max_version: &str) -> Result<bool, String> {
    let records = {
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        read_recorded()?.0
    };
    let lib = open_library()?;
    let libs = lib.installed();
    let assets = data_home()?.join("assets");
    for r in &records {
        if r.package.id == id && present(r, &libs, &assets)? && in_range(&r.package.version, min_version, max_version) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn extract_trust_keys(all: &[super::trust::TrustedKey]) -> (Vec<String>, Vec<String>) {
    let mut trusted = Vec::new();
    let mut revoked = Vec::new();
    for k in all {
        if k.revoked {
            revoked.push(k.key.clone());
        } else if k.scope.iter().any(|s| s == "repositories") {
            trusted.push(k.key.clone());
        }
    }
    (trusted, revoked)
}

fn downloads_dir() -> Result<PathBuf, String> {
    Ok(data_home()?.join(".download"))
}

fn clear_downloads() {
    if let Ok(dir) = downloads_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// What the reader refuses is not kept: a damaged blob in the cache would refuse every attempt after. A package there is no
/// room for is sound, and its downloads wait for the user to make room.
fn spoils_downloads(e: &oscairn_package::Error) -> bool {
    matches!(e, oscairn_package::Error::Refused(why) if !why.starts_with(pkg_read::NO_ROOM))
}

struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

/// `blobBytes` (`packages.cpp:221`): a blob whole, read in place from a folder or fetched and
/// checked against its SHA-256 and size.
fn blob_bytes(from: &mut dyn repository::Source, sha256: &str, size: u64, what: &str) -> Result<Vec<u8>, String> {
    let rel = repository::blob_path(sha256);
    let local = from.local(&rel)?;
    let _gone;
    let file = if local.as_os_str().is_empty() {
        let partial = data_home()?.join(format!(".install-{sha256}.partial"));
        from.fetch(sha256, size, &partial, &mut |_| {})?;
        _gone = RemoveOnDrop(Some(partial.clone()));
        partial
    } else {
        _gone = RemoveOnDrop(None);
        let ok = fs::metadata(&local).is_ok_and(|m| m.is_file() && m.len() == size)
            && oscairn_package::write::sha256_file(&local).is_ok_and(|h| h == sha256);
        if !ok {
            return Err(format!("refused: the package file for {what} is missing, or not the one the index names (changed or damaged): {rel}"));
        }
        local
    };
    let bytes = fs::read(&file).map_err(|_| format!("refused: the package file for {what} changed as it was read"))?;
    if bytes.len() as u64 != size || oscairn_package::sha256(&bytes) != sha256 {
        return Err(format!("refused: the package file for {what} changed as it was read"));
    }
    Ok(bytes)
}

/// `restore4` (`packages.cpp:284`): fetch (or read in place from a folder) and stage a format 4
/// release, skipping already-held parts and older asset libraries; refused if the lists withdraw it.
#[allow(clippy::too_many_arguments)]
fn restore4(
    from: &mut dyn repository::Source,
    package: &repository::Package,
    pick: &repository::Version,
    into: &Path,
    optional: &[String],
    held: &[SkipPart],
    asset_versions: &BTreeMap<String, String>,
    lists: &Lists,
    download: &Download,
    locked: &[super::WantedPlugin],
) -> Result<Package4, String> {
    let what = format!("{} {}", package.id, pick.version);
    if pick.manifest_size > MAX_MANIFEST_BYTES || pick.signature_size > 4096 {
        return Err(format!("refused: the package file for {what} is too large"));
    }
    let manifest_bytes = blob_bytes(from, &pick.manifest_sha256, pick.manifest_size, &what)?;
    let signature_bytes = blob_bytes(from, &pick.signature_sha256, pick.signature_size, &what)?;
    let sig_ok = json::preflight(&signature_bytes, 2).is_none()
        && json::parse(&signature_bytes)
            .and_then(|doc| signing::signature_from(&doc).ok())
            .is_some_and(|s| !s.key.is_empty() && key_id(&s.key) == package.publisher_key && verify(&s, &signing::archive_message(&manifest_bytes)));
    if !sig_ok {
        return Err(format!("refused: {what} is not signed by its publisher's key {}", package.publisher_key));
    }
    let cache = downloads_dir()?;
    let box_dir = cache.join(format!("manifest-{}", pick.manifest_sha256));
    fs::create_dir_all(box_dir.join("blobs")).map_err(|e| format!("{}: {e}", box_dir.display()))?;
    write_atomically_bytes(&box_dir.join("library.json"), &manifest_bytes)?;
    write_atomically_bytes(&box_dir.join("library.sig"), &signature_bytes)?;

    let Some(OpenedPackage4 { manifest, .. }) = open_package4(&box_dir)? else {
        return Err(format!("refused: {what} is not a package with parts, though its index says so"));
    };
    let this_platform = platform();
    // Refused before anything is fetched: a repository no longer has a revoked build's files.
    let mut signers = if package.publisher_key.is_empty() { Vec::new() } else { vec![package.publisher_key.clone()] };
    let mut builds = Vec::new();
    for q in &manifest.parts {
        for b in &q.builds {
            if q.platform == this_platform {
                builds.push(b.sha256.clone());
            }
            signers.extend(b.signatures.iter().map(|s| key_id(&s.key)));
        }
        // An app part is code too: its own signers and digest are held to the lists like a build's.
        if q.kind == Kind::App {
            if q.platform == this_platform {
                builds.push(q.sha256.clone());
            }
            signers.extend(q.signatures.iter().map(|s| key_id(&s.key)));
        }
    }
    let w = packages::withdrawal(lists, &package.id, &pick.version, &signers, &builds);
    if !w.reason.is_empty() {
        return Err(refuse(packages::withdrawn_saying(&package.id, &pick.version, &w)));
    }
    check_locked(&manifest, locked, &platform())?; // before any part is fetched
    let mut container = Container::open(&box_dir).map_err(format_package4_error)?.with_store(cache.clone());
    let local_manifest = from.local(&repository::blob_path(&pick.manifest_sha256))?;
    if !local_manifest.as_os_str().is_empty() {
        // <root>/blobs/<ab>/<sha256>
        if let Some(root) = local_manifest.parent().and_then(Path::parent).and_then(Path::parent) {
            container = container.with_tree(root.to_path_buf());
        }
    }
    let mut skip = held.to_vec();
    // An asset library newer here than the one it carries stays (RFC 0050, decision 7): that part is not fetched.
    for q in &manifest.parts {
        if q.kind == Kind::Assets {
            if let Some(a) = asset_versions.get(&q.id) {
                if repository::older(&q.version, a) {
                    skip.push(SkipPart {
                        kind: q.kind,
                        id: q.id.clone(),
                        version: q.version.clone(),
                        platform: q.platform.clone(),
                        listing: q.listing.clone(),
                        builds: Vec::new(),
                    });
                }
            }
        }
    }
    let selection = Selection {
        platform: Some(this_platform.clone()),
        optional: optional.to_vec(),
        skip: skip.clone(),
        room: None,
        no_builds: !oscairn_clap_host::dynamic_loading_allowed(),
    };
    let refused = |e: oscairn_package::Error| {
        if spoils_downloads(&e) {
            clear_downloads();
        }
        format_package4_error(e)
    };
    for round in 0u8.. {
        let mut missing = pkg_read::missing(&container, &selection).map_err(refused)?;
        if missing.is_empty() {
            break;
        }
        if round == 2 {
            return Err(format!("refused: the repository does not hold every file of {what}"));
        }
        // The blobs, not the listings that name them (kept by an earlier attempt, they are not asked for again).
        if !missing.iter().all(|(sha, _)| manifest.parts.iter().any(|q| q.listing == *sha)) {
            // Room for what is fetched and, beside it, what is staged from it (RFC 0050's free space check).
            let mut bytes: u64 = 0;
            for (_, sz) in &missing {
                bytes = bytes.saturating_add(*sz);
            }
            for q in &manifest.parts {
                let wanted = match q.kind {
                    Kind::Build | Kind::App if selection.no_builds => false,
                    Kind::Build | Kind::App => q.platform == this_platform,
                    _ => !q.optional || optional.iter().any(|o| o == &q.id),
                };
                if !skip.iter().any(|h| h.matches(q)) && wanted {
                    bytes = bytes.saturating_add(q.installed);
                }
            }
            if let Some(avail) = oscairn_package::space::available(&cache) {
                if avail < bytes {
                    return Err(format!(
                        "not a usable Oscairn package: there is not room for it on this device: it needs {} MiB",
                        bytes >> 20
                    ));
                }
            }
            missing = reuse(&data_home()?, &container, &manifest, held, missing, &cache, &download.cancel);
        }
        fetch_all(&*from, &missing, &cache, download)?;
    }
    if let Some(parent) = into.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let pkg = pkg_read::read(&container, into, &selection).map_err(refused)?;
    let keep = data_home()?.join("Parts");
    for (part, state) in pkg.manifest.parts.iter().zip(&pkg.parts) {
        if matches!(state, PartState::Read { .. }) {
            let bytes = container.blob_bytes(&part.listing, part.listing_size).map_err(format_package4_error)?;
            fs::create_dir_all(&keep).map_err(|e| format!("{}: {e}", keep.display()))?;
            write_atomically_bytes(&keep.join(format!("{}.json", part.listing)), &bytes)?;
        }
    }
    Ok(pkg)
}

/// Whether a release may be installed here: stable, not yanked, made for this platform and Oscairn, and not withdrawn.
fn offered(package: &repository::Package, v: &repository::Version, lists: &Lists, this_platform: &str) -> bool {
    let pub_keys = if package.publisher_key.is_empty() { Vec::new() } else { vec![package.publisher_key.clone()] };
    v.yanked.is_empty()
        && (v.channel.is_empty() || v.channel == "stable")
        && repository::incompatible(v, OSCAIRN_VERSION, this_platform).is_empty()
        && packages::withdrawal(lists, &package.id, &v.version, &pub_keys, &[]).reason.is_empty()
}

fn newest_version<'a>(
    package: &'a repository::Package,
    least: &str,
    newest: &str,
    lists: &Lists,
    this_platform: &str,
) -> Option<&'a repository::Version> {
    let mut pick: Option<&repository::Version> = None;
    for v in &package.versions {
        if offered(package, v, lists, this_platform)
            && (least.is_empty() || !repository::older(&v.version, least))
            && (newest.is_empty() || !repository::older(newest, &v.version))
            && pick.is_none_or(|cur| repository::older(&cur.version, &v.version))
        {
            pick = Some(v);
        }
    }
    pick
}

struct Fetched4 {
    package: Package4,
    into: PathBuf,
    optional: Vec<String>,
}

/// The start of the refusal of a package that does not hold the locked builds (reason `other-build`).
const OTHER_BUILD: &str = "refused: not the build this was saved with: ";

/// Refuses a package whose build of a locked plugin for this platform is another one, or that brings none of it.
fn check_locked(manifest: &Manifest, locked: &[super::WantedPlugin], this_platform: &str) -> Result<(), String> {
    let other: Vec<String> = locked
        .iter()
        .filter(|w| {
            !manifest.parts.iter().any(|q| q.platform == this_platform && q.builds.iter().any(|b| b.format == w.format && b.id == w.id && b.version == w.version && b.sha256 == w.sha256))
        })
        .map(|w| format!("{} {}", w.id, w.version))
        .collect();
    if other.is_empty() {
        Ok(())
    } else {
        Err(format!("{OTHER_BUILD}{}", other.join(", ")))
    }
}

/// Whether an installed package is `id` at `least` or later and not past `newest`; one recorded without a version counts as any.
fn satisfies(h: &InstalledPackage, id: &str, least: &str, newest: &str) -> bool {
    h.id == id && in_range(&h.version, least, newest)
}

struct ResolveCtx<'a> {
    from: &'a mut dyn repository::Source,
    index: &'a repository::Index,
    lists: &'a Lists,
    called: &'a str,
    this_platform: &'a str,
    have: &'a [InstalledPackage],
    held: &'a [SkipPart],
    asset_versions: &'a BTreeMap<String, String>,
    download: &'a Download,
    /// The builds the package asked for must hold.
    locked: &'a [super::WantedPlugin],
    fetched: Vec<Option<Fetched4>>,
    staging_dirs: Vec<PathBuf>,
    order: Vec<usize>,
    chain: Vec<String>,
    /// The packages (and asset libraries) found so far, each at the version that comes.
    planned: BTreeMap<String, String>,
}

impl ResolveCtx<'_> {
    fn fetch(&mut self, p: &repository::Package, v: &repository::Version, named: Option<&[String]>) -> Result<usize, String> {
        let picked: Vec<String> = match named {
            Some(list) => list.to_vec(),
            None => {
                let there = self.have.iter().find(|x| x.id == p.id && x.kind == "package");
                v.parts
                    .iter()
                    .filter(|q| q.role == "optional" && there.is_none_or(|t| t.parts.iter().any(|h| h.id == q.id)))
                    .map(|q| q.id.clone())
                    .collect()
            }
        };
        let into = staging_folder("install")?;
        self.staging_dirs.push(into.clone());
        let locked = if self.fetched.is_empty() { self.locked } else { &[] };
        step_begins(self.download, p, v);
        let got = restore4(self.from, p, v, &into, &picked, self.held, self.asset_versions, self.lists, self.download, locked);
        step_ends(self.download, got.is_ok());
        let got = got?;
        if got.manifest_sha256 != v.manifest_sha256 || got.manifest.id != p.id || got.manifest.release != v.version {
            return Err(format!("refused: the package file for {} {} is not the release the index names", p.id, v.version));
        }
        let idx = self.fetched.len();
        self.fetched.push(Some(Fetched4 { package: got, into, optional: picked }));
        Ok(idx)
    }

    fn visit(&mut self, at: usize) -> Result<(), String> {
        let needs: Vec<(String, String, String, bool)> = {
            let Some(Some(entry)) = self.fetched.get(at) else {
                return Err("internal error: missing staged dependency".to_owned());
            };
            let got = &entry.package;
            let mut list = Vec::new();
            for d in &got.manifest.dependencies {
                list.push((d.id.clone(), d.version.clone(), d.max_version.clone(), false));
            }
            for q in &got.manifest.plugins {
                for d in &q.assets {
                    let carried = got
                        .manifest
                        .parts
                        .iter()
                        .any(|part| part.kind == Kind::Assets && part.id == d.id && !repository::older(&part.version, &d.version));
                    if !carried {
                        list.push((d.id.clone(), d.version.clone(), String::new(), true));
                    }
                }
            }
            list
        };
        self.resolve(needs)?;
        self.order.push(at);
        Ok(())
    }

    /// Fetches each `(ID, least version, newest version, whether an asset library)` that is not here, after what it needs in turn.
    fn resolve(&mut self, needs: Vec<(String, String, String, bool)>) -> Result<(), String> {
        const DEEPEST: usize = 16;
        for (d_id, d_ver, d_max, asset) in needs {
            if asset {
                if self.asset_versions.get(&d_id).is_some_and(|a| !repository::older(a, &d_ver)) {
                    continue;
                }
            } else if self.have.iter().any(|h| satisfies(h, &d_id, &d_ver, &d_max)) {
                continue;
            }
            if self.chain.iter().any(|c| c == &d_id) {
                let mut cycle = self.chain.clone();
                cycle.push(d_id);
                return Err(format!("refused: a cycle of package dependencies: {}", cycle.join(" -> ")));
            }
            // One planned older than this needs is looked for again, so a repository with none new enough is named.
            if self.planned.get(&d_id).is_some_and(|v| asset || in_range(v, &d_ver, &d_max)) {
                continue;
            }
            if self.chain.len() >= DEEPEST {
                return Err(format!(
                    "refused: package dependencies nested deeper than {DEEPEST}: {} -> {d_id}",
                    self.chain.join(" -> ")
                ));
            }
            let mut found: Option<(&repository::Package, &repository::Version)> = None;
            for p in &self.index.packages {
                let v = if asset {
                    let mut best: Option<&repository::Version> = None;
                    for c in &p.versions {
                        let has_asset = c
                            .parts
                            .iter()
                            .any(|q| q.kind == "assets" && q.id == d_id && !repository::older(&q.version, &d_ver));
                        if has_asset
                            && offered(p, c, self.lists, self.this_platform)
                            && best.is_none_or(|cur| repository::older(&cur.version, &c.version))
                        {
                            best = Some(c);
                        }
                    }
                    best
                } else if p.id == d_id {
                    newest_version(p, &d_ver, &d_max, self.lists, self.this_platform)
                } else {
                    continue;
                };
                if let Some(rel) = v {
                    found = Some((p, rel));
                    break;
                }
            }
            let Some((dependency, release)) = found else {
                let kind = if asset { "asset library " } else { "package " };
                return Err(format!(
                    "{} needs the {kind}{d_id} {}, which {} does not have",
                    self.chain.join(" -> "),
                    wanted_versions(&d_ver, &d_max),
                    self.called
                ));
            };
            if asset && self.planned.contains_key(&dependency.id) {
                continue;
            }
            let next = self.fetch(dependency, release, None)?;
            self.planned.insert(d_id.clone(), d_ver);
            self.planned.insert(dependency.id.clone(), release.version.clone());
            self.chain.push(d_id);
            self.visit(next)?;
            self.chain.pop();
        }
        Ok(())
    }

    /// Stages what was resolved, in order, each judged by the types here and those declared by the ones before it (#892).
    fn stage(&mut self, types: &mut Vec<ItemType>, source: &str) -> Result<Vec<Staged4>, String> {
        let mut out = Vec::with_capacity(self.order.len());
        for at in std::mem::take(&mut self.order) {
            let Some(entry) = self.fetched.get_mut(at).and_then(Option::take) else {
                return Err("internal error: missing fetched package".to_owned());
            };
            let staged = stage_parts(&entry.package, &entry.into, true, types)?;
            declare(types, &staged);
            out.push(Staged4 { package: entry.package, staged, into: entry.into, optional: entry.optional, source: source.to_owned() });
        }
        Ok(out)
    }

    fn cleanup(&mut self) {
        for dir in self.staging_dirs.drain(..) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// The revocation lists an install from `index` is held to: its repository's own and the official one's.
fn lists_of(index: &Index, called: &str, official_name: &str) -> Result<Lists, String> {
    let official_key = packages::official().key;
    Ok(Lists {
        own: vec![index.revoked.clone()],
        official: if index.root_key == official_key { Vec::new() } else { packages::kept_revocations(&official_key)? },
        own_name: called.to_owned(),
        official_name: official_name.to_owned(),
    })
}

fn asset_versions(assets_root: &Path) -> BTreeMap<String, String> {
    asset_installed_libraries(assets_root)
        .into_iter()
        .map(|a| {
            let v = asset_library_version(assets_root, &a);
            (a, v)
        })
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

/// What fetching an archive's needs works with, read on the control thread.
struct Needs {
    /// The archive's own ID, which none of them may need.
    archive: String,
    wanted: Vec<Dependency>,
    start: JobStart,
    have: Vec<InstalledPackage>,
    held: Vec<SkipPart>,
    asset_versions: BTreeMap<String, String>,
}

/// The packages an archive needs with what they need in turn, staged in the order they go in, and why any are missing (#892).
/// Each comes from the repository its entry names, if that one is on here, else from the first that is on and has it; a
/// repository this device does not know is never asked.
fn fetch_needs(n: &Needs, download: &Download) -> Result<(Vec<Staged4>, Vec<String>), String> {
    let on: Vec<&Repository> = n.start.known.iter().filter(|r| r.enabled).collect();
    let official_name = n.start.known.first().map(|r| r.name.as_str()).unwrap_or_default();
    let this_platform = platform();
    let mut types = known_types()?;
    let mut planned_versions = BTreeMap::new();
    let mut out: Vec<Staged4> = Vec::new();
    let (mut unread, mut why) = (Vec::new(), BTreeMap::new());
    let mut wanted: Vec<&Dependency> = n.wanted.iter().collect();
    let from_here = |r: &Repository, d: &Dependency| {
        let named = packages::address_of(&d.repository);
        named == r.address || !on.iter().any(|x| x.address == named)
    };
    // Every repository it may take one from is read first, so the whole plan is known before anything is fetched (#986).
    let mut read_ones = Vec::new();
    for r in &on {
        if download.cancel.load(Ordering::Relaxed) || !wanted.iter().any(|d| from_here(r, d)) {
            continue;
        }
        let keys = RootKeys { trusted: n.start.trusted.clone(), revoked: n.start.revoked.clone(), expected: vec![r.key.clone()] };
        let read = read_repository(&r.address, &download.cancel, &keys, &n.start.known, &mut Seen::default())
            .and_then(|(from, index)| if index.format == 2 { Ok((from, index)) } else { Err("its index is of an older format".to_owned()) })
            .and_then(|(from, index)| lists_of(&index, &r.name, official_name).map(|lists| (from, index, lists)));
        match read {
            Ok((from, index, lists)) => read_ones.push((*r, from, index, lists)),
            Err(e) => unread.push(format!("{} could not be read: {e}", r.name)),
        }
    }
    let mut steps = Vec::new();
    let (mut seen, mut left) = (BTreeSet::from([n.archive.clone()]), wanted.clone());
    for (r, _, index, lists) in &read_ones {
        let (here, rest): (Vec<&Dependency>, Vec<&Dependency>) = left.into_iter().partition(|d| from_here(r, d) && index.packages.iter().any(|p| p.id == d.id));
        left = rest;
        let needs: Vec<(String, String)> = here.iter().map(|d| (d.id.clone(), d.version.clone())).collect();
        plan_needs(index, lists, &this_platform, &n.have, &needs, &mut seen, &mut steps);
    }
    planned(download, steps);
    for (r, mut from, index, lists) in read_ones {
        if download.cancel.load(Ordering::Relaxed) || !wanted.iter().any(|d| from_here(r, d)) {
            continue;
        }
        let mut ctx = ResolveCtx {
            from: &mut *from,
            index: &index,
            lists: &lists,
            called: &r.name,
            this_platform: &this_platform,
            have: &n.have,
            held: &n.held,
            asset_versions: &n.asset_versions,
            download,
            locked: &[],
            fetched: Vec::new(),
            staging_dirs: Vec::new(),
            order: Vec::new(),
            chain: vec![n.archive.clone()],
            planned: std::mem::take(&mut planned_versions),
        };
        wanted.retain(|d| {
            if !from_here(r, d) {
                return true;
            }
            let (before, mut declared) = (ctx.planned.clone(), types.clone());
            match ctx.resolve(vec![(d.id.clone(), d.version.clone(), d.max_version.clone(), false)]).and_then(|()| ctx.stage(&mut declared, &r.address)) {
                Ok(staged) => {
                    types = declared;
                    out.extend(staged);
                    false
                }
                Err(e) => {
                    // All of what this one needs is left out with it.
                    ctx.planned = before;
                    ctx.order.clear();
                    ctx.chain.truncate(1);
                    why.insert(d.id.clone(), e);
                    true
                }
            }
        });
        planned_versions = std::mem::take(&mut ctx.planned);
        ctx.staging_dirs.retain(|dir| !out.iter().any(|x| x.into == *dir));
        ctx.cleanup();
    }
    let mut notes: Vec<String> = wanted.iter().filter_map(|d| why.remove(&d.id)).collect();
    if !wanted.is_empty() {
        notes.append(&mut unread);
    }
    Ok((out, notes))
}

fn open_source(source: &str, cancel: Arc<AtomicBool>) -> Result<Box<dyn repository::Source>, String> {
    if source.is_empty() || source.len() > 4096 {
        return Err("a repository is a folder holding repository.json, or its https:// address".to_owned());
    }
    if packages::web(source) {
        repository::web(source, Some(cancel))
    } else {
        repository::folder(Path::new(source))
    }
}

/// The keys a repository is read with: those trusted for repositories, those revoked, and the only ones its source may have.
pub(super) struct RootKeys {
    pub(super) trusted: Vec<String>,
    pub(super) revoked: Vec<String>,
    pub(super) expected: Vec<String>,
}

/// `readRepository` (`packages.cpp`): a repository's root and index read and checked from `source`, its serial taken, and
/// its revocation list and mirrors kept. When a known repository's web address fails, each mirror its last root named is
/// read in its place: held to the root key recorded for that address and to the serials seen, so a mirror can serve this
/// repository, not older than seen, or nothing. Returns the place that answered, and its index.
pub(super) fn read_repository(source: &str, cancel: &Arc<AtomicBool>, keys: &RootKeys, known: &[Repository], seen: &mut Seen) -> Result<(Box<dyn repository::Source>, Index), String> {
    let kept_dir = data_home()?.join("Repositories");
    let read = |place: &str, seen: &mut Seen| {
        let mut from = open_source(place, Arc::clone(cancel))?;
        let index = repository::open(from.as_mut(), &keys.trusted, &keys.revoked, seen, Some(&kept_dir), &keys.expected)?;
        packages::see(&index.root_key, &index.repository, index.serial, &keys.trusted)?;
        packages::keep_revocations(&index)?;
        if let Some(r) = packages::known_as(known, source, &index.root_key) {
            packages::keep_mirrors(r, &index.mirrors)?;
        }
        Ok::<_, String>((from, index))
    };
    let mut why = match read(source, seen) {
        Ok(got) => return Ok(got),
        Err(e) => e,
    };
    let at = packages::address_of(source);
    if let Some(r) = known.iter().find(|r| r.address == at).filter(|_| packages::web(source) && time_known()) {
        for m in packages::kept_mirrors(r)? {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            // `seen` keeps what the repository's own address said, for the refusal, unless this mirror answers.
            let mut there = Seen::default();
            match read(&m, &mut there) {
                Ok(got) => {
                    *seen = there;
                    return Ok(got);
                }
                Err(e) => why += &format!("; its mirror {m}: {e}"),
            }
        }
    }
    Err(why)
}

impl Session {
    /// `Session::confirmApps` (`performance.cpp`): set or clear app install consents for the next call.
    pub fn confirm_apps(&mut self, consent: BTreeMap<String, AppConsent>) {
        self.packages_install.app_consent = consent;
    }

    /// `Session::revokedFile(Package4)` (`packages.cpp:723`).
    pub(super) fn revoked_file4(&self, p: &Package4) -> Result<String, String> {
        let mut signers = Vec::new();
        let mut builds = Vec::new();
        if let Some(sig) = p.signature.as_ref().filter(|s| !s.key.is_empty()) {
            signers.push(key_id(&sig.key));
        }
        let this_platform = platform();
        for part in &p.manifest.parts {
            for b in &part.builds {
                for s in &b.signatures {
                    signers.push(key_id(&s.key));
                }
                if part.platform == this_platform {
                    builds.push(b.sha256.clone());
                }
            }
            if part.kind == Kind::App {
                signers.extend(part.signatures.iter().map(|s| key_id(&s.key)));
                if part.platform == this_platform {
                    builds.push(part.sha256.clone());
                }
            }
        }
        let repos = self.repositories().map_err(|e| e.to_string())?;
        for r in repos {
            if !r.enabled {
                continue;
            }
            let lists = Lists {
                own: packages::kept_revocations(&r.key)?,
                official: Vec::new(),
                own_name: r.name,
                official_name: String::new(),
            };
            let w = packages::withdrawal(&lists, &p.manifest.id, &p.manifest.release, &signers, &builds);
            if !w.reason.is_empty() {
                return Ok(refuse(packages::withdrawn_saying(&p.manifest.id, &p.manifest.release, &w)));
            }
        }
        Ok(String::new())
    }

    /// `Session::heldListings` (`performance.cpp:3957`): parts currently installed on this device,
    /// carrying their full `SkipPart` identity (`kind`, `id`, `version`, `platform`, `listing`, `builds`).
    pub fn held_listings(&self) -> Result<Vec<SkipPart>, String> {
        let lib = open_library()?;
        let libraries = lib.installed();
        let assets = data_home()?.join("assets");
        let this_platform = platform();
        let records = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            read_recorded()?.0
        };
        let mut out = Vec::new();
        for r in &records {
            for (i, q) in r.package.parts.iter().enumerate() {
                let Some(listing) = r.listings.get(i) else { break };
                if listing.is_empty() {
                    continue;
                }
                let here = match q.kind.as_str() {
                    "library" => libraries.iter().any(|l| l.id == q.id),
                    "assets" => asset_library_version(&assets, &q.id) == q.version,
                    "build" => {
                        !r.package.other_build && q.platform == this_platform && {
                            let builds = r.part_builds.get(i).filter(|b| !b.is_empty()).unwrap_or(&r.plugins);
                            !builds.is_empty() && builds.iter().all(|(f, id, v)| stored_plugin(f, id, v).ok().flatten().is_some())
                        }
                    }
                    "app" => {
                        q.platform == this_platform && {
                            app_record(&q.id, &q.version).is_some_and(|a| a.listing == *listing)
                        }
                    }
                    _ => false,
                };
                if here {
                    if let Some(kind) = kind_from_name(&q.kind) {
                        out.push(SkipPart {
                            kind,
                            id: q.id.clone(),
                            version: q.version.clone(),
                            platform: q.platform.clone(),
                            listing: listing.clone(),
                            builds: if kind == Kind::Build { r.part_builds.get(i).filter(|b| !b.is_empty()).unwrap_or(&r.plugins).clone() } else { Vec::new() },
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// `Session::recordParts` (`performance.cpp:3916`). `partial`: `p` holds only what was chosen, so what an earlier
    /// import of the package recorded stays beside it.
    pub fn record_parts(
        &self,
        p: &Package4,
        optional: &[String],
        repository: &str,
        other_build: bool,
        app_grants: &BTreeMap<String, Vec<String>>,
        partial: bool,
    ) -> Result<(), String> {
        let existing = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            read_recorded()?.0
        };
        let lib = open_library()?;
        let libraries_dir = lib.libraries().to_path_buf();
        let this_platform = platform();
        let mut signers = Vec::new();
        if !other_build {
            if let Some(sig) = p.signature.as_ref().filter(|s| !s.key.is_empty()) {
                signers.push(key_id(&sig.key));
            }
        }
        // #854: its publisher's own file over a repository's package leaves it that repository's, and so still its publisher's alone.
        let kept = existing.iter().find(|x| x.package.id == p.manifest.id && !signers.is_empty() && x.package.signers.first() == signers.first());
        let repository = if repository.is_empty() { kept.map_or("", |x| x.package.repository.as_str()) } else { repository };
        let mut r = Recorded {
            package: InstalledPackage {
                id: p.manifest.id.clone(),
                version: p.manifest.release.clone(),
                kind: "package".to_owned(),
                repository: repository.to_owned(),
                sha256: if other_build { String::new() } else { p.manifest_sha256.clone() },
                signers,
                other_build,
                withdrawn: Withdrawal::default(),
                dependency: false,
                name: p.manifest.name.clone(),
                parts: Vec::new(),
            },
            plugins: Vec::new(),
            needs: p.manifest.dependencies.iter().map(|d| (d.id.clone(), d.version.clone())).collect(),
            listings: Vec::new(),
            optional: optional.to_vec(),
            grants: Vec::new(),
            part_builds: Vec::new(),
        };
        for (part, state) in p.manifest.parts.iter().zip(&p.parts) {
            if matches!(part.kind, Kind::Build | Kind::App) && part.platform != this_platform {
                continue;
            }
            if part.optional && !optional.iter().any(|o| o == &part.id) {
                continue;
            }
            if part.kind == Kind::Library && !libraries_dir.join(&part.id).is_dir() {
                continue;
            }
            let mut grants = Vec::new();
            if part.kind == Kind::App {
                let Some(here) = app_record(&part.id, &part.version).filter(|a| a.listing == part.listing) else { continue };
                grants = app_grants.get(&part.id).cloned().unwrap_or(here.permissions);
            }
            let mut builds = Vec::new();
            if part.kind == Kind::Build {
                if matches!(state, PartState::Absent) {
                    builds = verified_held_builds(&existing, part);
                    if builds.is_empty() {
                        continue;
                    }
                } else {
                    for b in &part.builds {
                        if stored_builds(&b.format, &b.id, &b.version).is_ok_and(|m| m.contains_key(&part.platform)) {
                            builds.push((b.format.clone(), b.id.clone(), b.version.clone()));
                        }
                    }
                    if builds.is_empty() {
                        continue;
                    }
                }
            }
            r.package.parts.push(PackagePartInfo {
                kind: part.kind.name().to_owned(),
                role: if part.optional { "optional" } else { "required" }.to_owned(),
                id: part.id.clone(),
                version: part.version.clone(),
                name: part.name.clone(),
                platform: part.platform.clone(),
                items: u32::try_from(part.items.len()).unwrap_or(u32::MAX),
                size: 0,
                installed: part.installed,
                here: true,
                status: String::new(),
            });
            r.listings.push(part.listing.clone());
            r.grants.push(grants);
            r.plugins.extend(builds.iter().cloned());
            r.part_builds.push(builds);
        }
        if r.package.parts.is_empty() {
            return Ok(());
        }
        if let Some(old) = existing.iter().find(|x| partial && x.package.id == p.manifest.id) {
            for (i, q) in old.package.parts.iter().enumerate() {
                let listing = old.listings.get(i).cloned().unwrap_or_default();
                let build = q.kind == "build";
                let again = r.package.parts.iter().zip(&r.listings).any(|(n, l)| n.kind == q.kind && if build { *l == listing } else { n.id == q.id });
                if again {
                    continue;
                }
                let builds = old.part_builds.get(i).filter(|b| !b.is_empty() || !build).unwrap_or(&old.plugins).clone();
                if q.role == "optional" && !r.optional.contains(&q.id) {
                    r.optional.push(q.id.clone());
                }
                r.package.parts.push(q.clone());
                r.listings.push(listing);
                r.grants.push(old.grants.get(i).cloned().unwrap_or_default());
                if build {
                    r.plugins.extend(builds.iter().cloned());
                }
                r.part_builds.push(builds);
            }
        }
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut all, _) = read_recorded()?;
        all.retain(|x| x.package.id != p.manifest.id);
        all.push(r);
        write_recorded(&all)
    }

    fn check_or_install_plugins(
        &self,
        p4: &Package4,
        sp: &StagedPlugins,
        accept_unsigned: bool,
        check_only: bool,
        replace: bool,
        exact_versions: bool,
    ) -> Result<Installed, InstallError> {
        let mut out = Installed::default();
        let this_platform = platform();
        let mut revoked: BTreeSet<(String, String)> = BTreeSet::new();
        let mut replaced: BTreeSet<(String, String)> = BTreeSet::new();
        let mut reused: BTreeMap<(String, String, String), String> = BTreeMap::new();
        let mut unknown = String::new();
        let signer_label = |sigs: &[Signature]| -> String {
            if sigs.is_empty() {
                return "no one (unsigned)".to_owned();
            }
            match self.judge("plugin", sigs) {
                Ok(s) if !s.key_name.is_empty() => format!("{} ({})", s.key, s.key_name),
                Ok(s) => s.key,
                Err(_) => "no one (unsigned)".to_owned(),
            }
        };
        for plugin in &sp.plugins {
            let there = stored_builds(&plugin.format, &plugin.id, &plugin.version)?;
            if !exact_versions && !replace && !there.contains_key(&this_platform) {
                if let Some(newer) = self.sound_compatible_installed(&plugin.format, &plugin.id, &plugin.version) {
                    reused.insert((plugin.format.clone(), plugin.id.clone(), plugin.version.clone()), newer);
                    continue;
                }
            }
            let mut pinned = Vec::new();
            for bp in there.values() {
                let sig_path = PathBuf::from(format!("{}.sig", bp.to_string_lossy()));
                if let Ok(list) = read_signatures(&sig_path) {
                    pinned.extend(list);
                }
            }
            for build in &plugin.builds {
                if let Some(existing) = there.get(&build.platform) {
                    if !replace || bundle_digest(existing).ok().as_deref() == Some(build.sha256.as_str()) {
                        continue;
                    }
                    // Never under the open Performance, as plugins.remove refuses.
                    let here = store_folder(&plugin.format, &plugin.id, &plugin.version)?.join(&this_platform);
                    if build.platform == this_platform && self.plays_build(&crate::files::real_folder(&here)) {
                        return Err(bad(format!(
                            "the open Performance plays {} {}; remove it from the Performance or open another before replacing its build",
                            plugin.name, plugin.version
                        ))
                        .into());
                    }
                    replaced.insert((plugin.id.clone(), build.platform.clone()));
                }
                let what = format!("{} {} ({})", plugin.name, plugin.version, build.platform);
                let is_replaced = replaced.contains(&(plugin.id.clone(), build.platform.clone()));
                if !pinned.is_empty() && !is_replaced && !build.signatures.iter().any(|b| pinned.iter().any(|k| k.key == b.key)) {
                    revoked.insert((plugin.id.clone(), build.path.clone()));
                    out.notes.push(format!(
                        "{what} is signed by {}, not by {}, who signed the {} {} installed here; it was not installed",
                        signer_label(&build.signatures),
                        signer_label(&pinned),
                        plugin.name,
                        plugin.version
                    ));
                    continue;
                }
                let mut s = self.judge("plugin", &build.signatures)?;
                s.name = plugin.name.clone();
                s.version = plugin.version.clone();
                s.platform = build.platform.clone();
                if s.status == "revoked" {
                    revoked.insert((plugin.id.clone(), build.path.clone()));
                    out.notes.push(format!("{what} is signed by a revoked key ({}); it was not installed", s.key));
                } else if s.status != "trusted" {
                    if !unknown.is_empty() {
                        unknown.push_str(", ");
                    }
                    unknown.push_str(&what);
                    if s.status == "unsigned" {
                        unknown.push_str(" unsigned");
                    } else {
                        unknown.push_str(&format!(" by an unknown key {}", s.key));
                    }
                }
                out.code.push(s);
            }
        }
        if !unknown.is_empty() && !accept_unsigned {
            return Err(InstallError::CodeRefused(CodeRefused {
                reason: "unknown-source".to_owned(),
                message: format!("it runs code from an unknown source: {unknown}; install it accepting unsigned code to go ahead"),
                code: out.code,
            }));
        }
        if check_only {
            return Ok(out);
        }
        for (pi, plugin) in sp.plugins.iter().enumerate() {
            if let Some(newer) = reused.get(&(plugin.format.clone(), plugin.id.clone(), plugin.version.clone())) {
                out.notes.push(format!("{} {} was skipped: compatible {} is already installed", plugin.name, plugin.version, newer));
                continue;
            }
            if !plugin.builds.iter().any(|b| b.platform == this_platform) {
                out.notes.push(format!("{} {} has no build for this device in the archive", plugin.name, plugin.version));
            }
            let there = stored_builds(&plugin.format, &plugin.id, &plugin.version)?;
            let mut stored = false;
            for build in &plugin.builds {
                if let Some(existing) = there.get(&build.platform) {
                    if !replaced.contains(&(plugin.id.clone(), build.platform.clone())) {
                        if bundle_digest(existing).ok().as_deref() != Some(build.sha256.as_str()) {
                            out.notes.push(format!(
                                "a different {} build of {} {} is already installed; it was kept",
                                build.platform, plugin.name, plugin.version
                            ));
                            out.other_build = true;
                        }
                        continue;
                    }
                }
                if revoked.contains(&(plugin.id.clone(), build.path.clone())) {
                    continue;
                }
                let later = sp.plugins.get(pi + 1..).is_some_and(|rest| rest.iter().any(|q| q.builds.iter().any(|b| b.path == build.path)));
                let license = if build.license.is_empty() { &p4.manifest.license } else { &build.license };
                let ui_exec = plugin
                    .ui
                    .as_ref()
                    .and_then(|u| u.module(&build.platform).and_then(|i| u.modules.get(i)).map(|m| m.path.replace("{platform}", &build.platform)));
                let ui_dir = ui_exec.as_ref().map(|_| sp.into.join(&build.part_listing).join("ui").join(&build.platform));
                store_build(&StoreBuild {
                    format: &plugin.format,
                    id: &plugin.id,
                    version: &plugin.version,
                    name: &plugin.name,
                    for_platform: &build.platform,
                    build: &sp.into.join(&build.path),
                    signatures: &build.signatures,
                    move_files: !later,
                    license,
                    cpu: build.cpu,
                    memory: build.memory,
                    ui_dir: ui_dir.as_deref(),
                    ui_exec: ui_exec.as_deref(),
                })?;
                if build.platform == this_platform {
                    stored = true;
                }
                let (src_url, src_rev) = if !build.source_url.is_empty() {
                    (&build.source_url, &build.source_revision)
                } else {
                    (&p4.manifest.source_url, &p4.manifest.source_revision)
                };
                let folder = store_folder(&plugin.format, &plugin.id, &plugin.version)?;
                if !src_url.is_empty() {
                    let json = format!("{{\"url\":{},\"revision\":{}}}\n", quote(src_url), quote(src_rev));
                    write_atomically(&folder.join("source.json"), &json)?;
                }
            }
            let folder = store_folder(&plugin.format, &plugin.id, &plugin.version)?;
            // Only with a build this install stored: a kept build keeps the UI it came with.
            if stored {
                let ui = folder.join(PLUGIN_UI);
                match &plugin.ui {
                    Some(u) => write_atomically(&ui, &format!("{}\n", u.text()))?,
                    None => match fs::remove_file(&ui) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(InstallError::Failed(format!("{}: {e}", ui.display()))),
                        _ => {}
                    },
                }
            }
            let sig_key = p4.signature.as_ref().map(|s| s.key.as_str()).unwrap_or("");
            let claimed = !plugin.opens_state_from.is_empty()
                && !sig_key.is_empty()
                && plugin.builds.iter().any(|b| b.signatures.iter().any(|s| s.key == sig_key))
                && stored_signed_by(&plugin.format, &plugin.id, &plugin.version, sig_key);
            if claimed && folder.is_dir() {
                let mut identity = read_plugin_identity(&folder);
                if !identity.claim_key.is_empty() && identity.claim_key != sig_key {
                    out.notes.push(format!("{} {} has a claim recorded under another key; this archive's was not kept", plugin.name, plugin.version));
                } else {
                    identity.opens_state_from = plugin.opens_state_from.clone();
                    identity.sound_changes = plugin.sound_changes.clone();
                    identity.claim_key = sig_key.to_owned();
                    write_plugin_identity(&folder, &identity)?;
                }
            }
            let lic_src = sp.into.join("Licenses");
            if lic_src.is_dir() && folder.is_dir() {
                let lic_dst = folder.join("Licenses");
                let _ = fs::remove_dir_all(&lic_dst);
                copy_recursive(&lic_src, &lic_dst)?;
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn install_library_unit(
        &mut self,
        p4: &Package4,
        part: &Part,
        unit: &StagedLibrary,
        as_library: bool,
        chosen: &[String],
        undo: &mut InstallUndo,
    ) -> Result<Installed, String> {
        let mut lib = open_library()?;
        let mut out = Installed::default();
        // Its samples and waveforms (the types the sample and waveform handlers keep), before anything else: every one verified
        // and named by its id, or none is kept; the samples added to the device's packs, one already here skipped.
        let files_of = |handler: &str| -> Vec<PathBuf> {
            let Some(t) = item_types::handler_type(&lib.types, handler).or_else(|| item_types::handler_type(&unit.types, handler)) else { return Vec::new() };
            unit.files.keys().filter(|f| f.starts_with(&format!("{}/", t.folder))).map(|f| unit.root.join(f)).collect()
        };
        let (packs, waveforms) = (files_of("sample"), files_of("waveform"));
        samples::check_waveforms(&waveforms)?;
        if !packs.is_empty() {
            samples::install_samples(&assets_root()?, &packs)?;
        }
        samples::install_waveforms(&assets_root()?, &waveforms)?;
        for t in &unit.types {
            if let Some(manifest) = unit.type_manifests.get(&t.id) {
                undo.file(&lib.type_file(t))?;
                lib.install_type(t.clone(), manifest)?;
            }
        }
        let all_types = lib.types.clone();
        let mut items: Vec<&Item> = Vec::new();
        let here: BTreeSet<&String> = part.items.iter().map(|i| &i.id).collect();
        for id in chosen {
            if !here.contains(id) {
                return Err(bad(format!("no item {id} in that archive")));
            }
        }
        let wanted: BTreeSet<&String> = chosen.iter().collect();
        for i in &part.items {
            if chosen.is_empty() || wanted.contains(&i.id) {
                items.push(i);
            }
        }
        // A setlist chosen brings the Performances its slots name (installUnpacked's).
        let mut n = 0;
        while let Some(&item) = items.get(n) {
            n += 1;
            if item.kind != "setlist" {
                continue;
            }
            let bytes = read_bounded(&unit.root.join(&item.path).join("setlist.json"), 1 << 20)?;
            for id in setlist::setlist_performances(&setlist::read_setlist(&bytes, &all_types)?) {
                if let (false, Some(at)) = (items.iter().any(|i| i.id == id), part.items.iter().find(|i| i.id == id)) {
                    items.push(at);
                }
            }
        }
        // The model items they name, for install_archive's missing_items once everything is in (RFC 0052).
        for i in items.iter().filter(|i| i.kind == "performance" || i.kind == "sound") {
            let Some(t) = item_types::item_type(&all_types, &i.kind) else { continue };
            let bytes = read_bounded(&unit.root.join(&i.path).join(&t.document), 4 * 1024 * 1024)?;
            let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", i.path)))?;
            out.missing_items.extend(saved_item_dependencies(&doc)?);
            // The samples it uses, into the user's samples by their hash, so they stay when a library goes.
            for mut r in assets_of(&unit.root.join(&i.path).join(&t.document))? {
                if r.library.is_empty() && r.path.split_once(':').is_some_and(|(t, _)| t.contains('.')) {
                    continue; // a model item reference (RFC 0052): missing_items says what is not here
                }
                let here = |f: &Path| f.is_file() && sha256_file(f).is_ok_and(|h| h == r.sha256);
                let carried = r.sha256.get(..16).filter(|p| p.bytes().all(|c| c.is_ascii_hexdigit()));
                let file = carried.and_then(|p| fs::read_dir(unit.root.join("Assets").join(p)).ok()?.flatten().map(|e| e.path()).find(|f| here(f)));
                let found = if let Some(f) = file {
                    self.import_asset(&f.to_string_lossy())?;
                    true
                } else if let Some((handler, id)) = content_ref(&r.path) {
                    samples::resolve(&assets_root()?, handler, id).is_ok()
                } else {
                    resolve_asset(&assets_root()?, &mut r).is_ok()
                };
                if !found {
                    out.notes.push(format!("{} uses a sample that is not in the archive or on this device: {}", i.name, r.path));
                }
            }
        }
        let mut placed: Vec<(String, PathBuf)> = Vec::new();
        if as_library {
            let root = lib.libraries().join(&part.id);
            let fresh_root = !root.exists();
            fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
            let mut created: Vec<PathBuf> = Vec::new();
            let mut aside: Vec<(PathBuf, PathBuf)> = Vec::new();
            let step = (|| -> Result<(), String> {
                for i in &items {
                    let doc_name: Option<String> = match item_types::item_type(&all_types, &i.kind) {
                        Some(t) if t.indexed() => Some(t.document.clone()),
                        _ => info::dormant_document(&unit.root.join(&i.path), &i.id)
                            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
                    };
                    let Some(doc_name) = doc_name else {
                        return Err(bad(format!("a dormant item has no valid document matching its ID: {}", i.path)));
                    };
                    let to = root.join(&i.path);
                    let meta = fs::symlink_metadata(&to);
                    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) || (meta.is_ok() && as_listed(i, &to, &unit.files)) {
                        out.skipped += 1;
                        continue;
                    }
                    if let Some(parent) = to.parent() {
                        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    if meta.is_err() {
                        created.push(to.clone());
                        placed.push((i.name.clone(), to.clone()));
                        move_into(&unit.root.join(&i.path), &to)?;
                        out.added += 1;
                        continue;
                    }
                    let Some(parent) = to.parent() else { return Err(bad("invalid item path")) };
                    let Some(fname) = to.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                        return Err(bad("invalid item path"));
                    };
                    let fresh = parent.join(format!(".{fname}.new"));
                    let old = parent.join(format!(".{fname}.old"));
                    let _ = fs::remove_dir_all(&fresh);
                    let _ = fs::remove_dir_all(&old);
                    if let Err(e) = move_into(&unit.root.join(&i.path), &fresh) {
                        let _ = fs::remove_dir_all(&fresh);
                        return Err(e);
                    }
                    let _ = fs::OpenOptions::new().write(true).open(fresh.join(&doc_name)).and_then(|f| f.set_modified(SystemTime::now()));
                    fs::rename(&to, &old).map_err(|e| format!("{}: {e}", to.display()))?;
                    aside.push((to.clone(), old));
                    fs::rename(&fresh, &to).map_err(|e| format!("{}: {e}", to.display()))?;
                    placed.push((i.name.clone(), to.clone()));
                    created.push(to);
                    out.added += 1;
                }
                if let Ok(bytes) = read_bounded(&root.join("library.json"), MAX_MANIFEST_BYTES) {
                    if let Some(doc) = json::parse(&bytes) {
                        if let Ok(prev_items) = json_array(doc.member("items"), 1 << 20) {
                            for prev in prev_items {
                                let Ok(path) = json_text(prev.member("path")) else { continue };
                                if part.items.iter().any(|i| i.path == path) {
                                    continue;
                                }
                                let gone = root.join(&path);
                                let Some(parent) = gone.parent() else { continue };
                                let Some(name) = gone.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                                let top = parent.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                // <type folder>/<name>, or Items/<type id>/<name> (#775).
                                let grand = parent.parent();
                                let known_or_dormant = !top.is_empty()
                                    && !top.starts_with('.')
                                    && ((grand == Some(root.as_path()) && top != "Types" && top != "Assets" && top != "Items")
                                        || grand == Some(root.join("Items").as_path()));
                                if !known_or_dormant
                                    || name.is_empty()
                                    || name.starts_with('.')
                                    || !fs::symlink_metadata(&gone).is_ok_and(|m| m.file_type().is_dir())
                                {
                                    continue;
                                }
                                let old = parent.join(format!(".{name}.old"));
                                let _ = fs::remove_dir_all(&old);
                                if fs::rename(&gone, &old).is_ok() {
                                    aside.push((gone, old));
                                }
                            }
                        }
                    }
                }
                write_atomically(&root.join("library.json"), &manifest_json_v3_for_library(p4, part, &unit.files))?;
                let library_names: BTreeMap<String, String> = lib.installed().into_iter().map(|l| (l.id, l.name)).collect();
                for i in &items {
                    for x in lib.items() {
                        if x.id == i.id && !x.library.is_empty() && x.library != part.id {
                            let other = library_names
                                .get(&x.library)
                                .filter(|name| !name.is_empty() && **name != x.library)
                                .map(|name| format!("{name} ({})", x.library))
                                .unwrap_or_else(|| x.library.clone());
                            out.notes.push(format!("{} (ID {}) is also in the library {}; the newest, {} ({}), is the one used", i.name, i.id, other, part.name, part.id));
                            break;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(e) = step {
                for made in created {
                    let _ = fs::remove_dir_all(made);
                }
                for (was, old) in aside {
                    let _ = fs::rename(old, was);
                }
                if fresh_root {
                    let _ = fs::remove_dir_all(&root);
                }
                let _ = lib.rescan();
                return Err(e);
            }
            for (_, old) in aside {
                let _ = fs::remove_dir_all(old);
            }
            let _ = lib.rescan();
            self.note_unfit(&placed, &mut out);
            return Ok(out);
        }
        // Unlocked: copy into the user's own storage under fresh IDs (sounds, performances, setlists).
        let rank = |kind: &str| match kind {
            "sound" => 0u8,
            "performance" => 1,
            _ => 2,
        };
        items.sort_by_key(|i| rank(&i.kind));
        let _ = lib.rescan();
        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        for i in items {
            let Some(t) = item_types::item_type(&all_types, &i.kind) else {
                return Err(bad(format!("unknown item kind {}", i.kind)));
            };
            if let Some(copy) = lib.items().iter().find(|x| x.library.is_empty() && x.origin.library == part.id && x.origin.item == i.id) {
                if copy.hash == copy.origin.hash {
                    ids.insert(i.id.clone(), copy.id.clone());
                    out.skipped += 1;
                    continue;
                }
            }
            let src_doc = unit.root.join(&i.path).join(&t.document);
            if i.kind == "performance" && !ids.is_empty() {
                if let Ok(bytes) = read_bounded(&src_doc, 4 * 1024 * 1024) {
                    let mut text = String::from_utf8_lossy(&bytes).into_owned();
                    for (from, id) in &ids {
                        let needle = format!("\"sound\":{}", quote(from));
                        let with = format!("\"sound\":{}", quote(id));
                        text = text.replace(&needle, &with);
                    }
                    write_atomically(&src_doc, &text)?;
                }
            }
            if i.kind == "setlist" && !ids.is_empty() {
                let bytes = read_bounded(&src_doc, 1024 * 1024)?;
                let mut sl = setlist::read_setlist(&bytes, &all_types)?;
                for page in &mut sl.pages {
                    for slot in page.slots.iter_mut().flatten() {
                        if let Some(copy_id) = ids.get(&slot.id) {
                            slot.id = copy_id.clone();
                        }
                    }
                }
                if let Some(folder) = src_doc.parent() {
                    let _ = setlist::write_setlist(folder, sl, &all_types)?;
                }
            }
            let hash = info::content_hash_file(&src_doc)?;
            if let Some(here) = lib.items().iter().find(|x| {
                if x.in_place || x.kind != i.kind || (x.id != i.id && x.origin.item != i.id) {
                    return false;
                }
                let there = Path::new(&x.path).join(&t.document);
                let Ok(bytes) = read_bounded(&there, 4 * 1024 * 1024) else { return false };
                // As written here, or as an export of it carries it (its plugins by their builds' names).
                let exported = || with_build_names(String::from_utf8(bytes.clone()).ok()?).ok();
                info::content_hash_of(&bytes, &there).is_ok_and(|h| h == hash)
                    || exported().is_some_and(|text| info::content_hash_of(text.as_bytes(), &there).is_ok_and(|h| h == hash))
            }) {
                ids.insert(i.id.clone(), here.id.clone());
                out.skipped += 1;
                continue;
            }
            let to = lib.new_folder(&i.name, &i.kind)?;
            undo.folder(&to)?;
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            move_into(&unit.root.join(&i.path), &to)?;
            placed.push((i.name.clone(), to.clone()));
            let doc = to.join(&t.document);
            let mut item_info = info::read_info_file(&doc, &t.format, &all_types)?;
            item_info.id = fresh_id();
            item_info.parent.clear();
            item_info.revision = fresh_id();
            item_info.hash = info::content_hash_file(&doc)?;
            item_info.origin = Origin { library: part.id.clone(), item: i.id.clone(), hash: info::managed_content_hash_file(&doc)? };
            info::write_info(&doc, &item_info)?;
            ids.insert(i.id.clone(), item_info.id);
            out.added += 1;
        }
        let _ = lib.rescan();
        self.note_unfit(&placed, &mut out);
        Ok(out)
    }

    /// RFC 0025: what will not fit this device, from its plugins' estimates (its own measurements, else the packages'
    /// declared ones), is said; installed all the same, as opening refuses it. `placed`: each new item's name and folder.
    fn note_unfit(&mut self, placed: &[(String, PathBuf)], out: &mut Installed) {
        for (name, folder) in placed {
            let why = self.unfit(&folder.to_string_lossy());
            if !why.is_empty() {
                out.notes.push(format!("{name} does not fit this device: it {why}"));
            }
        }
    }

    /// `Session::installParts` (`performance.cpp:3628`): install a staged format 4 package.
    #[allow(clippy::too_many_arguments)]
    pub fn install_parts(
        &mut self,
        p: &Package4,
        as_library_own: bool,
        chosen: &[String],
        optional: &[String],
        accept_unsigned: bool,
        check_only: bool,
        replace: bool,
        record_as: Option<&str>,
        consent: &BTreeMap<String, AppConsent>,
    ) -> Result<Installed, InstallError> {
        let into = staging_folder("install")?;
        fs::create_dir_all(&into).map_err(|e| format!("{}: {e}", into.display()))?;
        let staged = match known_types().and_then(|types| stage_parts(p, &into, false, &types)) {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_dir_all(&into);
                return Err(InstallError::Failed(e));
            }
        };
        let result = self.install_staged_parts(p, &staged, as_library_own, chosen, optional, accept_unsigned, check_only, replace, record_as, consent, false, true);
        let _ = fs::remove_dir_all(&into);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn install_staged_parts(
        &mut self,
        p: &Package4,
        staged: &StagedParts,
        as_library_own: bool,
        chosen: &[String],
        optional: &[String],
        accept_unsigned: bool,
        check_only: bool,
        replace: bool,
        record_as: Option<&str>,
        consent: &BTreeMap<String, AppConsent>,
        partial: bool,
        exact_versions: bool,
    ) -> Result<Installed, InstallError> {
        check_host(&p.manifest)?;
        settle_apps()?;
        let mut out = Installed::default();
        let records = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            read_recorded()?.0
        };
        let signer = p.signer();
        let taken = record_conflict(&records, &p.manifest.id, &signer);
        if !taken.is_empty() {
            return Err(InstallError::Failed(refuse(taken)));
        }
        let lib = open_library()?;
        let libraries_dir = lib.libraries().to_path_buf();
        let assets_dir = data_home()?.join("assets");
        let this_platform = platform();

        // Shared asset libraries: signer owns the ID, one listing per version, never older.
        let mut assets_to_install = Vec::new();
        for u in &staged.assets {
            let Some(part) = p.manifest.parts.get(u.part_idx) else { continue };
            let here = asset_library_version(&assets_dir, &part.id);
            if here.is_empty() {
                assets_to_install.push(u);
                continue;
            }
            let owner = library_owner("asset", &part.id, &libraries_dir, &assets_dir)?.0;
            if owner != signer && !(owner == "unsigned" && replace) {
                return Err(InstallError::Failed(refuse(format!(
                    "the asset library {} is installed here from the key {owner}; this package is signed by {signer}, another publisher",
                    part.id
                ))));
            }
            if here == part.version {
                let listing = recorded_listing(&records, "assets", &part.id, &part.version);
                if !listing.is_empty() && listing != part.listing {
                    return Err(InstallError::Failed(refuse(format!(
                        "the asset library {} {} here is not the one this package carries: one version has one set of files",
                        part.id, part.version
                    ))));
                }
                continue;
            }
            if repository::older(&part.version, &here) {
                out.notes.push(format!(
                    "{} carries the asset library {} {}; the newer {here} here is kept",
                    p.manifest.name, part.id, part.version
                ));
                continue;
            }
            assets_to_install.push(u);
        }

        // Libraries: chosen optional ones, one listing per version, chosen items alone when named.
        let wanted: BTreeSet<&String> = chosen.iter().collect();
        let mut libraries_to_install: Vec<(&StagedLibrary, Vec<String>)> = Vec::new();
        for u in &staged.libraries {
            let Some(part) = p.manifest.parts.get(u.part_idx) else { continue };
            if part.optional && !optional.iter().any(|o| o == &part.id) {
                continue;
            }
            let locked = as_library_own || part.id != p.manifest.id;
            if locked {
                // Where a file system ignores case, an ID differing only in case names another library's folder: never two in one.
                if let Some(there) = fs::canonicalize(libraries_dir.join(&part.id)).ok().and_then(|f| Some(f.file_name()?.to_string_lossy().into_owned())) {
                    if there != part.id && there.eq_ignore_ascii_case(&part.id) {
                        return Err(InstallError::Failed(bad(format!("another library is installed in that folder: {there}"))));
                    }
                }
                let _ = library_owner("library", &part.id, &libraries_dir, &assets_dir)?;
            }
            let listing = recorded_listing(&records, "library", &part.id, &part.version);
            if !listing.is_empty() && listing != part.listing {
                return Err(InstallError::Failed(refuse(format!(
                    "the library {} {} here is not the one this package carries: one version has one set of files",
                    part.id, part.version
                ))));
            }
            if locked && listing.is_empty() {
                let why = owner_conflict("library", &part.id, &part.version, &signer, replace, &libraries_dir, &assets_dir)?;
                if !why.is_empty() {
                    if part.id == p.manifest.id {
                        return Err(InstallError::Failed(refuse(why)));
                    }
                    out.notes.push(format!("{} carries the library {} {}, not installed: {why}", p.manifest.name, part.id, part.version));
                    continue;
                }
            }
            let items: Vec<String> = part.items.iter().filter(|i| wanted.contains(&i.id)).map(|i| i.id.clone()).collect();
            if !chosen.is_empty() && items.is_empty() {
                continue;
            }
            libraries_to_install.push((u, items));
        }
        let here: BTreeSet<&String> =
            staged.libraries.iter().filter_map(|u| p.manifest.parts.get(u.part_idx)).flat_map(|part| part.items.iter().map(|x| &x.id)).collect();
        for id in chosen {
            if !here.contains(id) {
                return Err(InstallError::Failed(refuse(format!("no item {id} in that package"))));
            }
        }

        // Skipped build parts (#745): verify manifest build claims against verified held builds. Where no binary may load
        // (iOS, #965), build parts are never read and nothing is held.
        for (part, state) in p.manifest.parts.iter().zip(&p.parts) {
            if !oscairn_clap_host::dynamic_loading_allowed() {
                break;
            }
            if part.kind != Kind::Build || part.platform != this_platform || !matches!(state, PartState::Absent) {
                continue;
            }
            if verified_held_builds(&records, part).is_empty() {
                return Err(InstallError::Failed(refuse("a build part does not match the build installed here")));
            }
        }

        // Apps: judge, verify permissions/updates/data ownership, check consent.
        struct AppInstall {
            part_idx: usize,
            root: PathBuf,
            signer: Signer,
            key: String,
            permissions: Vec<String>,
            confirmed: u64,
        }
        let mut unconfirmed = String::new();
        let mut apps_to_install = Vec::new();
        let mut app_grants: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (idx, (part, state)) in p.manifest.parts.iter().zip(&p.parts).enumerate() {
            if part.kind != Kind::App || part.platform != this_platform || !oscairn_clap_host::dynamic_loading_allowed() {
                continue;
            }
            let mut s = self.judge("app", &part.signatures)?;
            s.name = part.name.clone();
            s.version = part.version.clone();
            s.platform = part.platform.clone();
            let what = format!("the app {} {}", part.name, part.version);
            if s.status == "revoked" {
                return Err(InstallError::Failed(refuse(format!("{what} is signed by a revoked key ({})", s.key))));
            }
            let PartState::Read { root, .. } = state else {
                let Some(here) = app_record(&part.id, &part.version).filter(|a| a.listing == part.listing) else {
                    return Err(InstallError::Failed(refuse(format!("{what} is not installed here"))));
                };
                app_grants.insert(part.id.clone(), here.permissions);
                continue;
            };
            if device_name(&part.id) {
                return Err(InstallError::Failed(refuse(format!("the app ID {} names a device on Windows", part.id))));
            }
            let twin = app_case_twin(&part.id)?;
            if !twin.is_empty() {
                return Err(InstallError::Failed(refuse(format!(
                    "the app {twin} is installed or has kept data here, whose ID differs from {} in case alone",
                    part.id
                ))));
            }
            let mut asked = Vec::new();
            let app_bytes = read_bounded(&root.join("app.json"), 256 * 1024)?;
            let app_doc = json::parse(&app_bytes).ok_or_else(|| bad("invalid app.json"))?;
            if let Some(list) = app_doc.member("permissions") {
                for x in json_array(Some(list), 64)? {
                    let name = json_text(Some(x))?;
                    if !APP_PERMISSIONS.contains(&name.as_str()) {
                        return Err(InstallError::Failed(refuse(format!("{what} asks for an unknown permission: {name}"))));
                    }
                    if !asked.iter().any(|a| a == &name) {
                        asked.push(name);
                    }
                }
            }
            let key = if s.status == "unsigned" { String::new() } else { s.public_key.clone() };
            let versions = app_versions(&part.id, false)?;
            let mut granted: Option<Vec<String>> = None;
            let mut confirmed: u64 = 0;
            if versions.iter().any(|v| v == &part.version) {
                let Some(here) = app_record(&part.id, &part.version) else {
                    return Err(InstallError::Failed(refuse(format!("the record of {what} here cannot be read; remove it and install it again"))));
                };
                if here.listing != part.listing {
                    return Err(InstallError::Failed(refuse(format!(
                        "{what} here is not the one this package carries: one version has one set of files"
                    ))));
                }
                app_grants.insert(part.id.clone(), here.permissions);
                continue;
            }
            for v in &versions {
                if same_version(v, &part.version) {
                    return Err(InstallError::Failed(refuse(format!("{what} is the same version as the {v} here, under another name"))));
                }
            }
            if let Some(newest) = versions.last() {
                if repository::older(&part.version, newest) {
                    return Err(InstallError::Failed(refuse(format!(
                        "the app {} {newest} here is newer than this package's {}",
                        part.name, part.version
                    ))));
                }
                let Some(here) = app_record(&part.id, newest) else {
                    return Err(InstallError::Failed(refuse(format!(
                        "the record of the app {} {newest} here cannot be read, so no update can be held to its publisher; remove it and install it again",
                        part.name
                    ))));
                };
                if here.key.is_empty() {
                    return Err(InstallError::Failed(refuse(format!(
                        "the app {} {newest} here was installed unsigned, so no update can be shown to be its publisher's; remove it first",
                        part.name
                    ))));
                }
                let Some(by) = part.signatures.iter().find(|x| x.key == here.key) else {
                    return Err(InstallError::Failed(refuse(format!(
                        "{what} is not signed by the key that installed it ({})",
                        key_id(&here.key)
                    ))));
                };
                let mut pinned = self.judge("app", std::slice::from_ref(by))?;
                if pinned.status != "trusted" {
                    return Err(InstallError::Failed(refuse(format!(
                        "{what} is signed by the key that installed it, which is not trusted for apps here"
                    ))));
                }
                pinned.name = s.name;
                pinned.version = s.version;
                pinned.platform = s.platform;
                s = pinned;
                granted = Some(here.permissions);
                confirmed = here.confirmed;
            } else {
                let (owner, read_ok) = data_owner(&part.id)?;
                let data_dir = data_home()?.join("AppData").join(&part.id);
                let has_data = fs::read_dir(&data_dir).is_ok_and(|mut d| d.next().is_some());
                if !read_ok || owner.as_ref().is_some_and(|(w, k)| w != &part.id || k != &key) || (owner.is_none() && has_data) {
                    let who = owner.as_ref().map_or(part.id.as_str(), |(w, _)| w.as_str());
                    return Err(InstallError::Failed(refuse(format!(
                        "there is kept data of the app {who} here that is not this publisher's; remove that data first (apps.removeData)"
                    ))));
                }
            }
            let shown = if s.status == "unsigned" { "" } else { s.public_key.as_str() };
            let yes = consent.get(&part.id).filter(|c| c.version == part.version && c.key == shown);
            let asks_more = match &granted {
                None => true,
                Some(g) => asked.iter().any(|x| !g.iter().any(|k| k == x)),
            };
            if asks_more {
                if yes.is_some_and(|c| asked.iter().all(|x| c.permissions.iter().any(|k| k == x))) {
                    confirmed = unix_now();
                } else {
                    if !unconfirmed.is_empty() {
                        unconfirmed.push_str(", ");
                    }
                    unconfirmed.push_str(&format!("{} {}", part.name, part.version));
                }
            }
            s.id = part.id.clone();
            s.permissions = asked.clone();
            s.granted = granted;
            app_grants.insert(part.id.clone(), asked.clone());
            apps_to_install.push(AppInstall { part_idx: idx, root: root.clone(), signer: s, key, permissions: asked, confirmed });
        }

        let unknown_app = apps_to_install.iter().any(|a| a.signer.status != "trusted");
        let decided = out.notes.clone();
        let exact_plugins = exact_versions || p.manifest.dependencies.iter().any(|d| !d.max_version.is_empty());
        if let Some(sp) = &staged.plugins {
            add_installed(&mut out, self.check_or_install_plugins(p, sp, accept_unsigned || unknown_app, true, replace, exact_plugins)?);
        }
        for a in &apps_to_install {
            out.code.push(a.signer.clone());
        }
        let unknown_build = out.code.iter().any(|s| s.kind != "app" && matches!(s.status.as_str(), "unsigned" | "unknown"));
        if !unconfirmed.is_empty() && (accept_unsigned || !unknown_build) {
            return Err(InstallError::CodeRefused(CodeRefused {
                reason: "permissions".to_owned(),
                message: format!("the app {unconfirmed} waits for you to confirm what it may do; install it from the install prompt"),
                code: out.code,
            }));
        }
        if unknown_app && !accept_unsigned {
            let mut unknown = String::new();
            for s in &out.code {
                if matches!(s.status.as_str(), "unsigned" | "unknown") {
                    if !unknown.is_empty() {
                        unknown.push_str(", ");
                    }
                    unknown.push_str(&format!("{} {} ({})", s.name, s.version, s.platform));
                    if s.status == "unsigned" {
                        unknown.push_str(" unsigned");
                    } else {
                        unknown.push_str(&format!(" by an unknown key {}", s.key));
                    }
                }
            }
            return Err(InstallError::CodeRefused(CodeRefused {
                reason: "unknown-source".to_owned(),
                message: format!("it runs code from an unknown source: {unknown}; install it accepting unsigned code to go ahead"),
                code: out.code,
            }));
        }
        if check_only {
            return Ok(out);
        }
        out.code.clear();
        out.notes = decided;

        // What to take back should it fail or be cut short (#220, #877).
        let mut undo = InstallUndo::new(&format!("{} {}", p.manifest.name, p.manifest.release))?;

        let apply: Result<(), InstallError> = (|| {
            for u in assets_to_install {
                let Some(part) = p.manifest.parts.get(u.part_idx) else { continue };
                let before = asset_library_version(&assets_dir, &part.id);
                let asset_lib_dir = data_home()?.join("AssetLibraries").join(&part.id);
                undo.asset(&part.id, &before, &library_name(&assets_dir, &part.id))?;
                undo.folder(&asset_lib_dir)?;
                let license = if part.license.is_empty() { &p.manifest.license } else { &part.license };
                install_asset_library(&part.id, &part.version, &u.files, &u.root.join("Assets"), license, true, u.licenses.as_deref())?;
                write_atomically(&signer_file(&part.id)?, &format!("{signer}\n"))?;
                register_library(&assets_dir, &asset_lib_dir.join(&part.version), &part.id, &part.name, &u.files)?;
                out.added = out.added.saturating_add(u32::try_from(u.files.len()).unwrap_or(u32::MAX));
            }
            inject_fault("assets")?;

            if let Some(sp) = &staged.plugins {
                for q in &sp.plugins {
                    undo.folder(&store_folder(&q.format, &q.id, &q.version)?)?;
                }
                add_installed(&mut out, self.check_or_install_plugins(p, sp, accept_unsigned, false, replace, exact_plugins)?);
                for q in &p.manifest.plugins {
                    let folder = store_folder(&q.format, &q.id, &q.version)?;
                    if !folder.is_dir() {
                        continue;
                    }
                    let mut needs = String::new();
                    for d in &q.assets {
                        needs.push_str(&format!("{}\t{}\n", d.id, d.version));
                    }
                    let list = folder.join("assets.tsv");
                    if needs.is_empty() {
                        let _ = fs::remove_file(list);
                    } else {
                        write_atomically(&list, &needs)?;
                    }
                }
            }
            inject_fault("builds")?;

            libraries_to_install.sort_by_key(|(u, _)| p.manifest.parts.get(u.part_idx).is_some_and(|part| part.optional));
            for (u, items) in libraries_to_install {
                let Some(part) = p.manifest.parts.get(u.part_idx) else { continue };
                let as_library = as_library_own || part.id != p.manifest.id;
                let root = libraries_dir.join(&part.id);
                if as_library {
                    undo.folder(&root)?;
                }
                add_installed(&mut out, self.install_library_unit(p, part, u, as_library, &items, &mut undo)?);
                // A locked library keeps its package's license texts, which an export of its items carries (RFC 0052).
                if as_library {
                    for (q, state) in p.manifest.parts.iter().zip(&p.parts) {
                        if let (Kind::Licenses, PartState::Read { root: texts, .. }) = (q.kind, state) {
                            let _ = fs::remove_dir_all(root.join("Licenses"));
                            copy_recursive(texts, &root.join("Licenses"))?;
                        }
                    }
                }
                if as_library && recorded_listing(&records, "library", &part.id, &part.version).is_empty() {
                    owner_kept("library", &part.id, &part.version, &signer, &libraries_dir)?;
                }
            }
            inject_fault("libraries")?;

            for app in apps_to_install {
                let Some(part) = p.manifest.parts.get(app.part_idx) else { continue };
                let folder = app_folder(&part.id, &part.version)?;
                undo.app(&folder)?;
                remove_app(&folder);
                fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
                let plat_dir = folder.join(&this_platform);
                move_into(&app.root, &plat_dir)?;
                if let Ok(bytes) = read_bounded(&plat_dir.join("app.json"), 256 * 1024) {
                    if let Some(doc) = json::parse(&bytes) {
                        if let Some(Value::String(prog)) = doc.member("builds").and_then(|b| b.member(&this_platform)) {
                            let rel = Path::new(prog);
                            if is_safe_relative_exec(rel) {
                                make_executable(&plat_dir.join(rel));
                            }
                        }
                    }
                }
                let granted_json: Vec<String> = app.permissions.iter().map(|x| quote(x)).collect();
                let installed_json = format!(
                    "{{\"listing\":{},\"name\":{},\"installed\":{},\"key\":{},\"status\":{},\"permissions\":[{}],\"confirmed\":{}}}\n",
                    quote(&part.listing),
                    quote(&part.name),
                    part.installed,
                    quote(&app.key),
                    quote(&app.signer.status),
                    granted_json.join(","),
                    app.confirmed,
                );
                write_atomically(&folder.join("installed.json"), &installed_json)?;
                app_writable(&folder, false);
                let of = owner_file(&part.id)?;
                if !of.exists() {
                    undo.file(&of)?;
                    if let Some(parent) = of.parent() {
                        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    write_atomically(&of, &format!("{}\n{}\n", part.id, app.key))?;
                }
                let data_dir = data_home()?.join("AppData").join(&part.id);
                fs::create_dir_all(&data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
                out.code.push(app.signer);
            }
            inject_fault("apps")?;

            if let Some(repo) = record_as {
                undo.file(&recorded_file()?)?;
                self.record_parts(p, optional, repo, out.other_build, &app_grants, partial)?;
            }
            inject_fault("record")?;
            Ok(undo.commit()?)
        })();
        self.library = None; // package installs can declare types; reopen the cached library next time
        self.item_listing.forget();

        if let Err(err) = apply {
            if let Err(e) = undo.undo() {
                eprintln!("oscairn: an install that failed is taken back at the next start: {e}");
            }
            undo.close();
            if let Ok(mut l) = open_library() {
                let _ = l.rescan();
            }
            return Err(err);
        }
        let _ = inject_fault("commit");
        undo.close();

        for q in &p.manifest.plugins {
            for d in &q.assets {
                let have_ver = asset_library_version(&assets_dir, &d.id);
                let missing = asset_library_root(&assets_dir, &d.id).is_none() || (!d.version.is_empty() && repository::older(&have_ver, &d.version));
                if missing {
                    let suffix = if have_ver.is_empty() { String::new() } else { format!(" (this device has {have_ver})") };
                    out.notes.push(format!("{} needs the asset library {} {} or later, which is not installed{suffix}", q.name, d.id, d.version));
                }
            }
        }
        for d in &p.manifest.dependencies {
            if !package_installed(&d.id, &d.version, &d.max_version)? {
                out.notes.push(format!("{} needs the package {} {}, which is not installed", p.manifest.name, d.id, wanted_versions(&d.version, &d.max_version)));
            }
        }
        if let Some(mf_spec) = &p.manifest.models_for {
            if record_as.is_none_or(str::is_empty) {
                let mf = self.describe_models_for(&mf_spec.id, &mf_spec.version, "", "", false)?;
                if !mf.installed && !mf.warning.is_empty() {
                    out.notes.push(mf.warning.clone());
                }
                out.models_for = Some(mf);
            }
        }
        for q in &p.manifest.plugins {
            let has_build = p
                .manifest
                .parts
                .iter()
                .any(|part| part.kind == Kind::Build && part.platform == this_platform && part.builds.iter().any(|b| b.format == q.format && b.id == q.id && b.version == q.version));
            if !has_build {
                out.notes.push(format!("{} {} has no build for this device in the package", q.name, q.version));
            }
        }
        Ok(out)
    }

    /// `Session::installArchive` (`performance.cpp:3032`).
    pub fn install_archive(
        &mut self,
        file: &str,
        as_library: bool,
        chosen: &[String],
        accept_unsigned: bool,
        optional: Option<&[String]>,
    ) -> Result<Installed, InstallError> {
        self.install_archive_choice(file, as_library, chosen, None, accept_unsigned, optional)
    }

    /// RFC 0006, "Choosing what to import": `chosen` items with what they need, and the plugins and apps in `programs` by
    /// ID. No items and no `programs`: everything. `programs` given: `chosen` as it is, none meaning no items.
    pub fn install_archive_choice(
        &mut self,
        file: &str,
        as_library: bool,
        chosen: &[String],
        programs: Option<&[String]>,
        accept_unsigned: bool,
        optional: Option<&[String]>,
    ) -> Result<Installed, InstallError> {
        self.install_archive_after(file, as_library, chosen, programs, accept_unsigned, optional, Vec::new(), false)
    }

    /// `install_archive_choice` with explicit `exact_versions` control (#1037).
    #[allow(clippy::too_many_arguments)]
    pub fn install_archive_choice_exact(
        &mut self,
        file: &str,
        as_library: bool,
        chosen: &[String],
        programs: Option<&[String]>,
        accept_unsigned: bool,
        optional: Option<&[String]>,
        exact_versions: bool,
    ) -> Result<Installed, InstallError> {
        self.install_archive_after(file, as_library, chosen, programs, accept_unsigned, optional, Vec::new(), exact_versions)
    }

    /// The staged packages of `needs` that may go in, and why each other may not. The yes to an archive's code is not one to
    /// theirs, which nobody was shown: code from an unknown source keeps its package out, and what needs that one.
    fn admit(&mut self, mut needs: Vec<Staged4>, consent: &BTreeMap<String, AppConsent>, exact_versions: bool) -> (Vec<Staged4>, Vec<String>) {
        let (mut out, mut notes) = (BTreeSet::new(), Vec::new());
        needs.retain(|x| {
            let m = &x.package.manifest;
            let why = match m.dependencies.iter().find(|d| out.contains(&d.id)) {
                Some(d) => format!("it needs {}", d.id),
                None => match self.install_staged_parts(&x.package, &x.staged, true, &[], &x.optional, false, true, false, None, consent, false, exact_versions) {
                    Ok(_) => return true,
                    Err(InstallError::CodeRefused(e)) => e.message,
                    Err(InstallError::Invalid(e) | InstallError::Failed(e)) => e,
                },
            };
            notes.push(format!("{} {} was not installed: {why}", m.id, m.release));
            out.insert(m.id.clone());
            false
        });
        (needs, notes)
    }

    /// `install_archive_choice`, a whole archive after the packages it `needs`.
    #[allow(clippy::too_many_arguments)]
    fn install_archive_after(
        &mut self,
        file: &str,
        as_library: bool,
        chosen: &[String],
        programs: Option<&[String]>,
        accept_unsigned: bool,
        optional: Option<&[String]>,
        needs: Vec<Staged4>,
        exact_versions: bool,
    ) -> Result<Installed, InstallError> {
        let partial = !chosen.is_empty() || programs.is_some();
        if chosen.is_empty() && programs.is_some_and(<[String]>::is_empty) {
            return Err(InstallError::Invalid("nothing was chosen to install".to_owned()));
        }
        let home = data_home()?;
        fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
        recover_installs(&home);
        remove_stale_staging(&home);
        let path = Path::new(file);
        if let Some(OpenedPackage4 { manifest, here, .. }) = open_package4(path)? {
            check_host(&manifest)?;
            // A choice unpacks every optional part the file holds: what is chosen may need one.
            let picked: Vec<String> = match optional {
                Some(list) if !partial => list.to_vec(),
                _ => manifest
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(i, q)| q.optional && here.get(*i).copied().unwrap_or(false))
                    .map(|(_, q)| q.id.clone())
                    .collect(),
            };
            let into = staging_folder("install")?;
            let container = Container::open(path).map_err(format_package4_error)?;
            let selection = Selection {
                platform: Some(platform()),
                optional: picked.clone(),
                skip: Vec::new(),
                room: None,
                no_builds: !oscairn_clap_host::dynamic_loading_allowed(),
            };
            let mut pkg = pkg_read::read(&container, &into, &selection).map_err(format_package4_error)?;
            let keep = home.join("Parts");
            let consent = self.packages_install.app_consent.clone();
            let result = (|| -> Result<Installed, InstallError> {
                for (part, state) in pkg.manifest.parts.iter().zip(&pkg.parts) {
                    if matches!(state, PartState::Read { .. }) {
                        let bytes = container.blob_bytes(&part.listing, part.listing_size).map_err(format_package4_error)?;
                        fs::create_dir_all(&keep).map_err(|e| format!("{}: {e}", keep.display()))?;
                        write_atomically_bytes(&keep.join(format!("{}.json", part.listing)), &bytes)?;
                    }
                }
                let why = self.revoked_file4(&pkg)?;
                if !why.is_empty() {
                    return Err(InstallError::Failed(why));
                }
                let mut types = known_types()?;
                if !partial {
                    let (needs, notes) = self.admit(needs, &consent, true);
                    for x in &needs {
                        declare(&mut types, &x.staged);
                    }
                    let staged = stage_parts(&pkg, &into, false, &types)?;
                    let mut first = Installed { notes, ..Installed::default() };
                    if !needs.is_empty() {
                        // Its own code is judged before anything goes in, so an archive refused brings nothing.
                        self.install_staged_parts(&pkg, &staged, as_library, &[], &picked, accept_unsigned, true, false, None, &consent, false, exact_versions)?;
                    }
                    for x in &needs {
                        let done = self.install_staged_parts(&x.package, &x.staged, true, &[], &x.optional, false, false, false, Some(&x.source), &consent, false, true)?;
                        add_installed(&mut first, Installed { missing_items: Vec::new(), ..done });
                        first.dependencies.push((x.package.manifest.id.clone(), x.package.manifest.release.clone()));
                    }
                    let out = self.install_staged_parts(&pkg, &staged, as_library, &[], &picked, accept_unsigned, false, false, Some(""), &consent, false, exact_versions)?;
                    first.models_for.clone_from(&out.models_for);
                    add_installed(&mut first, out);
                    return Ok(first);
                }
                let choice = packages_choose::choose(&mut pkg, chosen, programs.unwrap_or_default(), optional.unwrap_or_default())?;
                let staged = stage_parts(&pkg, &into, false, &types)?;
                let mut out =
                    self.install_staged_parts(&pkg, &staged, as_library, &choice.items, &choice.optional, accept_unsigned, false, false, Some(""), &consent, true, exact_versions)?;
                if !choice.note.is_empty() {
                    out.notes.insert(0, choice.note);
                }
                Ok(out)
            })();
            let _ = fs::remove_dir_all(&into);
            let mut out = result?;
            let lib = open_library()?;
            out.missing_items = missing_items_of(std::mem::take(&mut out.missing_items), &lib.types, lib.all_items());
            return Ok(out);
        }
        let is_dir = fs::metadata(path).is_ok_and(|m| m.is_dir());
        if !is_dir && !looks_like_zip(path) {
            return Err(InstallError::Failed("not a usable Oscairn archive: it is not a zip archive".to_owned()));
        }
        Err(InstallError::Failed("not a usable Oscairn archive: format 3 archives are not supported".to_owned()))
    }

    /// RFC 0052's catalog lookup by type and hash, with optional same-ID inexact matches.
    pub fn find_item(&mut self, item_type: &str, sha256: &str, id: &str) -> Result<Vec<FoundItem>, FindItemError> {
        let clean = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && !s.bytes().any(|c| c < 0x20 || c == 0x7f)
        };
        if !clean(item_type, 128)
            || sha256.len() != 64
            || !sha256.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || (!id.is_empty() && (id.len() > 64 || !repository::plain_id(id)))
        {
            return Err(FindItemError::Invalid(
                "packages.findItem takes a type, a SHA-256 and an optional plain item ID".into(),
            ));
        }
        let all_keys = self.trusted_keys().map_err(|e| match e {
            super::trust::TrustError::Invalid(message) => FindItemError::Invalid(message),
            super::trust::TrustError::Failed(message) => FindItemError::Failed(message),
        })?;
        let (trusted, revoked) = extract_trust_keys(&all_keys);
        let known = self.repositories().map_err(|e| FindItemError::Failed(e.to_string()))?;
        let ships = self.shipped_repositories();
        let mut keys = RootKeys { trusted, revoked, expected: Vec::new() };
        let mut out = Vec::new();
        for r in known.iter().filter(|r| r.enabled) {
            keys.expected = packages::recorded_keys(&known, &ships, &r.address, &self.packages_install.preinstall_folder);
            let (_, index) = read_repository(&r.address, &Arc::new(AtomicBool::new(false)), &keys, &known, &mut Seen::default())?;
            for p in &index.packages {
                for v in &p.versions {
                    if !v.yanked.is_empty() || (!v.channel.is_empty() && v.channel != "stable") {
                        continue;
                    }
                    for q in &v.parts {
                        if q.kind != "library" {
                            continue;
                        }
                        for item in &q.typed {
                            if item.r#type != item_type {
                                continue;
                            }
                            let exact = item.sha256 == sha256;
                            if !exact && (id.is_empty() || item.id != id) {
                                continue;
                            }
                            out.push(FoundItem {
                                repository: r.address.clone(),
                                package: p.id.clone(),
                                release: v.version.clone(),
                                part: q.id.clone(),
                                id: item.id.clone(),
                                sha256: item.sha256.clone(),
                                exact,
                            });
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            b.exact.cmp(&a.exact).then_with(|| {
                if a.release != b.release {
                    if repository::older(&a.release, &b.release) {
                        return std::cmp::Ordering::Greater;
                    }
                    if repository::older(&b.release, &a.release) {
                        return std::cmp::Ordering::Less;
                    }
                }
                a.repository
                    .cmp(&b.repository)
                    .then_with(|| a.package.cmp(&b.package))
                    .then_with(|| a.release.cmp(&b.release))
                    .then_with(|| a.part.cmp(&b.part))
                    .then_with(|| a.id.cmp(&b.id))
                    .then_with(|| a.sha256.cmp(&b.sha256))
            })
        });
        out.truncate(16); // RFC 0052's result cap
        Ok(out)
    }

    /// `Session::listRepository` (`packages.cpp:457`).
    pub fn list_repository(&mut self, source: &str) -> Result<u64, PackageJobError> {
        let JobStart { trusted, revoked, known } = self.job_start()?;
        let have = self.installed_packages().map_err(PackageJobError::Failed)?;
        let ships = self.shipped_repositories();
        let expected = packages::recorded_keys(&known, &ships, source, &self.packages_install.preinstall_folder);
        let official_name = known.first().map(|r| r.name.clone()).unwrap_or_default();
        let keys = RootKeys { trusted, revoked, expected };

        let source_owned = source.to_owned();
        Ok(self.start_job(move |out, cancel| {
            let mut seen = Seen::default();
            let read = read_repository(&source_owned, &cancel, &keys, &known, &mut seen);
            out.root_key = seen.root_key;
            out.claimed_name = seen.name;
            let (_, index) = read?;
            if let Some(r) = packages::known_as(&known, &source_owned, &index.root_key) {
                out.name = r.name.clone();
            }
            out.repository = index.repository.clone();
            out.serial = index.serial;
            let official_key = packages::official().key;
            let lists = Lists {
                own: vec![index.revoked],
                official: if index.root_key == official_key {
                    Vec::new()
                } else {
                    packages::kept_revocations(&official_key)?
                },
                own_name: if out.name.is_empty() { packages::address_of(&source_owned) } else { out.name.clone() },
                official_name,
            };
            let r = packages::known_as(&known, &source_owned, &index.root_key);
            let address = if packages::web(&source_owned) {
                packages::address_of(&source_owned)
            } else if let Some(found) = r.filter(|x| packages::web(&x.address)) {
                found.address.clone()
            } else {
                String::new()
            };
            let this_platform = platform();
            let all_packages = index.packages;
            for p in &all_packages {
                let mut listed = RepositoryPackage {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    summary: p.summary.clone(),
                    license: p.license.clone(),
                    publisher: p.publisher_name.clone(),
                    publisher_key: p.publisher_key.clone(),
                    tags: p.tags.clone(),
                    versions: Vec::new(),
                };
                let pub_keys = if p.publisher_key.is_empty() { Vec::new() } else { vec![p.publisher_key.clone()] };
                for v in &p.versions {
                    let incompatible = repository::incompatible(v, OSCAIRN_VERSION, &this_platform);
                    let withdrawn = packages::withdrawal(&lists, &p.id, &v.version, &pub_keys, &[]);
                    let parts: Vec<PackagePartInfo> = v
                        .parts
                        .iter()
                        .map(|q| PackagePartInfo {
                            kind: q.kind.clone(),
                            role: q.role.clone(),
                            id: q.id.clone(),
                            version: q.version.clone(),
                            name: String::new(),
                            platform: String::new(),
                            items: u32::try_from(q.items).unwrap_or(u32::MAX),
                            size: q.size,
                            installed: q.installed,
                            here: true,
                            status: String::new(),
                        })
                        .collect();
                    let exports: Vec<(String, String)> = if address.is_empty() {
                        Vec::new()
                    } else {
                        v.exports
                            .iter()
                            .map(|e| {
                                let suffix = if e.is_empty() { String::new() } else { format!("-{e}") };
                                let url = format!("{address}/exports/{}/{}/{}-{}{suffix}.olib", p.id, v.version, p.id, v.version);
                                (e.clone(), url)
                            })
                            .collect()
                    };
                    let models_for = v.models_for.as_ref().map(|(mid, mver)| {
                        let inst = have.iter().any(|h| h.id == *mid && (mver.is_empty() || h.version.is_empty() || !repository::older(&h.version, mver)));
                        if inst {
                            return ModelsFor { id: mid.clone(), version: mver.clone(), installed: true, ..ModelsFor::default() };
                        }
                        let in_this = all_packages.iter().any(|q| {
                            q.id == *mid
                                && q.versions.iter().any(|cv| {
                                    let qk = if q.publisher_key.is_empty() { Vec::new() } else { vec![q.publisher_key.clone()] };
                                    cv.yanked.is_empty()
                                        && (cv.channel.is_empty() || cv.channel == "stable")
                                        && packages::withdrawal(&lists, &q.id, &cv.version, &qk, &[]).reason.is_empty()
                                        && (mver.is_empty() || !repository::older(&cv.version, mver))
                                })
                        });
                        let (repo, repo_name) = if in_this {
                            (if address.is_empty() { packages::address_of(&source_owned) } else { address.clone() }, out.name.clone())
                        } else {
                            (String::new(), String::new())
                        };
                        let what = if mver.is_empty() { mid.clone() } else { format!("{mid} {mver} or later") };
                        let tail = if repo.is_empty() {
                            String::new()
                        } else {
                            format!(" (available from {})", if repo_name.is_empty() { &repo } else { &repo_name })
                        };
                        ModelsFor {
                            id: mid.clone(),
                            version: mver.clone(),
                            installed: false,
                            warning: format!("These models are for {what}, which is not installed{tail}"),
                            repository: repo,
                            repository_name: repo_name,
                        }
                    });
                    listed.versions.push(PackageVersion {
                        version: v.version.clone(),
                        channel: v.channel.clone(),
                        yanked: v.yanked.clone(),
                        incompatible,
                        sha256: v.manifest_sha256.clone(),
                        size: v.size,
                        installed: v.installed,
                        types: v.types.iter().cloned().collect(),
                        dependencies: v.dependencies.clone(),
                        withdrawn,
                        parts,
                        exports,
                        models_for,
                    });
                }
                out.packages.push(listed);
            }
            Ok(())
        }))
    }

    /// The keys and repositories a job works with; Busy while another runs.
    pub(super) fn job_start(&mut self) -> Result<JobStart, PackageJobError> {
        if let Some(id) = self.packages_install.package_work.as_ref().map(|w| w.id) {
            if self.package_job(id).is_ok_and(|j| j.state == "running") {
                return Err(PackageJobError::Busy("a package job is running; wait for it to finish".to_owned()));
            }
        }
        let all_keys = self.trusted_keys().map_err(|e| match e {
            super::trust::TrustError::Invalid(m) => PackageJobError::Invalid(m),
            super::trust::TrustError::Failed(m) => PackageJobError::Failed(m),
        })?;
        let (trusted, revoked) = extract_trust_keys(&all_keys);
        let known = self.repositories().map_err(|e| PackageJobError::Failed(e.to_string()))?;
        Ok(JobStart { trusted, revoked, known })
    }

    /// The most files of a package this device fetches at once (its profile's `repositories.downloads`); 0: as many as
    /// the source takes. A job already running keeps its number.
    pub fn set_downloads_at_once(&mut self, most: usize) {
        self.packages_install.downloads_at_once = most;
    }
    pub fn downloads_at_once(&self) -> usize {
        self.packages_install.downloads_at_once
    }

    /// Runs a job that installs nothing on its own thread, filling in what `packages.job` answers when it ends.
    pub(super) fn start_job(&mut self, run: impl FnOnce(&mut PackageJob, Arc<AtomicBool>) -> Result<(), String> + Send + 'static) -> u64 {
        self.packages_install.package_jobs += 1;
        let id = self.packages_install.package_jobs;
        let download = Arc::new(Download::default());
        let shared = Arc::new(Mutex::new(PackageWorkShared {
            job: PackageJob { id, state: "running".to_owned(), ..PackageJob::default() },
            unpacked: false,
            parts: Vec::new(),
            archive: None,
            models_for_in_repo: false,
            canceled: false,
        }));
        let (download_bg, shared_bg) = (Arc::clone(&download), Arc::clone(&shared));
        // Drop the previous completed job (joins its thread) before starting the next.
        self.packages_install.package_work = None;
        let handle = thread::spawn(move || {
            let mut out = PackageJob { id, ..PackageJob::default() };
            match run(&mut out, Arc::clone(&download_bg.cancel)) {
                Ok(()) => out.state = "done".to_owned(),
                Err(e) => {
                    out.state = "failed".to_owned();
                    out.error = e;
                }
            }
            if let Ok(mut guard) = shared_bg.lock() {
                guard.job = out;
            }
        });
        self.packages_install.package_work = Some(PackageWork {
            id,
            download,
            install: false,
            shared,
            accept_unsigned: false,
            consent: BTreeMap::new(),
            replace: false,
            thread: Some(handle),
            pause: None,
        });
        id
    }

    /// `library.install` of a whole archive that needs packages this device lacks (#892): a job that fetches them from the
    /// repositories that are on, then installs them and the archive. None when it lacks none, or no repository is on: the
    /// archive installs at once.
    /// The packages an archive needs (#990), each with how an install of the whole archive gets it: `installed` when
    /// a package here satisfies it, `download` when a repository is on to fetch it from, else `missing`.
    pub fn archive_needs(&mut self, file: &str) -> Result<Vec<(Dependency, &'static str)>, String> {
        let Ok(Some(OpenedPackage4 { manifest, .. })) = open_package4(Path::new(file)) else { return Ok(Vec::new()) };
        if manifest.dependencies.is_empty() {
            return Ok(Vec::new());
        }
        let have = self.installed_packages()?;
        let fetch = self.repositories().map_err(|e| e.to_string())?.iter().any(|r| r.enabled);
        Ok(manifest
            .dependencies
            .into_iter()
            .map(|d| {
                let state = if have.iter().any(|h| satisfies(h, &d.id, &d.version, &d.max_version)) {
                    "installed"
                } else if fetch {
                    "download"
                } else {
                    "missing"
                };
                (d, state)
            })
            .collect())
    }

    /// Whether an already-installed package `h` satisfies dependency `d` of `manifest`,
    /// taking sound-compatibility into account when `exact_versions` is false (#1037).
    fn dependency_satisfied(&self, manifest: &Manifest, h: &InstalledPackage, d: &Dependency, exact_versions: bool) -> bool {
        if !satisfies(h, &d.id, &d.version, &d.max_version) {
            return false;
        }
        if exact_versions || !d.max_version.is_empty() || h.version == d.version || d.version.is_empty() {
            return true;
        }
        // A newer package version is installed and no maxVersion was pinned: check whether any plugin
        // in the archive that belongs to this package has an incompatible newer build installed.
        let recorded_plugins: Vec<(String, String, String)> = {
            let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            read_recorded()
                .map(|(recs, _)| {
                    recs.into_iter()
                        .filter(|r| r.package.id == h.id && r.package.version == h.version)
                        .flat_map(|r| r.plugins)
                        .collect()
                })
                .unwrap_or_default()
        };
        for p in &manifest.plugins {
            let matching_newer = recorded_plugins.iter().any(|(f, i, v)| f == &p.format && i == &p.id && repository::older(&p.version, v));
            if matching_newer && stored_builds(&p.format, &p.id, &p.version).map_or(true, |b| b.is_empty()) && self.sound_compatible_installed(&p.format, &p.id, &p.version).is_none() {
                return false;
            }
        }
        true
    }

    pub fn install_archive_with_needs(
        &mut self,
        file: &str,
        as_library: bool,
        accept_unsigned: bool,
        optional: Option<&[String]>,
        exact_versions: bool,
    ) -> Result<Option<u64>, PackageJobError> {
        // What is wrong with the file, its install says.
        let Ok(Some(OpenedPackage4 { manifest, .. })) = open_package4(Path::new(file)) else { return Ok(None) };
        if manifest.dependencies.is_empty() {
            return Ok(None);
        }
        let have = self.installed_packages().map_err(PackageJobError::Failed)?;
        let wanted: Vec<Dependency> = manifest
            .dependencies
            .iter()
            .filter_map(|d| {
                let mut dep = d.clone();
                if exact_versions && !dep.version.is_empty() && oscairn_package::rules::semver(&dep.version) {
                    dep.max_version = dep.version.clone();
                }
                if have.iter().any(|h| self.dependency_satisfied(&manifest, h, &dep, exact_versions)) {
                    None
                } else {
                    // If a newer version is installed but rejected for sound incompatibility, pin to exact version so it installs side-by-side.
                    if !exact_versions && dep.max_version.is_empty() && !dep.version.is_empty() && oscairn_package::rules::semver(&dep.version) && have.iter().any(|h| satisfies(h, &dep.id, &dep.version, "")) {
                        dep.max_version = dep.version.clone();
                    }
                    Some(dep)
                }
            })
            .collect();
        if wanted.is_empty() || !self.repositories().map_err(|e| PackageJobError::Failed(e.to_string()))?.iter().any(|r| r.enabled) {
            return Ok(None);
        }
        let start = self.job_start()?;
        let home = data_home().map_err(PackageJobError::Failed)?;
        remove_stale_staging(&home);
        let needs = Needs {
            archive: manifest.id.clone(),
            wanted,
            start,
            have,
            held: self.held_listings().map_err(PackageJobError::Failed)?,
            asset_versions: asset_versions(&home.join("assets")),
        };
        let mut archive = ArchiveInstall { file: file.to_owned(), as_library, optional: optional.map(<[String]>::to_vec), exact_versions, notes: Vec::new() };
        self.packages_install.package_jobs += 1;
        let id = self.packages_install.package_jobs;
        let download = Arc::new(Download { at_once: self.packages_install.downloads_at_once, ..Download::default() });
        let title = Path::new(file).file_name().map_or_else(|| file.to_owned(), |n| n.to_string_lossy().into_owned());
        plan_begins(&download, title, Some(import_step(file, &manifest)));
        let shared = Arc::new(Mutex::new(PackageWorkShared {
            job: PackageJob { id, state: "running".to_owned(), package: manifest.id, version: manifest.release, ..PackageJob::default() },
            unpacked: false,
            parts: Vec::new(),
            archive: None,
            models_for_in_repo: false,
            canceled: false,
        }));
        let (download_bg, shared_bg) = (Arc::clone(&download), Arc::clone(&shared));
        self.packages_install.package_work = None;
        let pause_bg = super::InstallPause::new(Arc::clone(&self.shared));
        let handle = thread::spawn(move || {
            let _pause = pause_bg; // dropped as the thread ends, even by a panic
            let fetched = fetch_needs(&needs, &download_bg);
            let fetched_ok = fetched.is_ok();
            let (parts, notes) = fetched.unwrap_or_else(|e| (Vec::new(), vec![e]));
            plan_ends(&download_bg, fetched_ok && !download_bg.cancel.load(Ordering::Relaxed));
            archive.notes = notes;
            let mut guard = shared_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.parts = parts;
            guard.archive = Some(archive);
            guard.unpacked = true;
            if guard.canceled {
                guard.end_canceled();
            }
        });
        let consent = self.packages_install.app_consent.clone();
        let pause = Some(super::InstallPause::new(Arc::clone(&self.shared)));
        self.packages_install.package_work = Some(PackageWork { id, download, install: true, shared, accept_unsigned, consent, replace: false, thread: Some(handle), pause });
        Ok(Some(id))
    }

    /// The last step of that job, on the control thread: the archive goes in after what was fetched.
    fn finish_archive(&mut self, archive: ArchiveInstall, needs: Vec<Staged4>, accept_unsigned: bool, consent: BTreeMap<String, AppConsent>) -> Result<Installed, InstallError> {
        let staged: Vec<PathBuf> = needs.iter().map(|x| x.into.clone()).collect();
        self.confirm_apps(consent);
        let result = self.install_archive_after(&archive.file, archive.as_library, &[], None, accept_unsigned, archive.optional.as_deref(), needs, archive.exact_versions);
        self.confirm_apps(BTreeMap::new());
        for into in staged {
            let _ = fs::remove_dir_all(into);
        }
        match result {
            Ok(mut out) => {
                out.notes.extend(archive.notes);
                Ok(out)
            }
            Err(InstallError::Failed(m)) => Err(InstallError::Failed([vec![m], archive.notes].concat().join("; "))),
            Err(e) => Err(e),
        }
    }

    /// `Session::installFromRepository` (`packages.cpp:498`); with `locked`, only a release holding those builds.
    #[allow(clippy::too_many_arguments)]
    pub fn install_from_repository(
        &mut self,
        source: &str,
        id: &str,
        version: &str,
        accept_unsigned: bool,
        replace: bool,
        optional: Option<&[String]>,
        locked: &[super::WantedPlugin],
    ) -> Result<u64, PackageJobError> {
        if let Some(prev_id) = self.packages_install.package_work.as_ref().map(|w| w.id) {
            if self.package_job(prev_id).is_ok_and(|j| j.state == "running") {
                return Err(PackageJobError::Busy("a package job is running; wait for it to finish".to_owned()));
            }
        }
        if id.is_empty() {
            return Err(PackageJobError::Invalid("which package?".to_owned()));
        }
        let all_keys = self.trusted_keys().map_err(|e| match e {
            super::trust::TrustError::Invalid(m) => PackageJobError::Invalid(m),
            super::trust::TrustError::Failed(m) => PackageJobError::Failed(m),
        })?;
        let (trusted, revoked) = extract_trust_keys(&all_keys);
        let home = data_home().map_err(PackageJobError::Failed)?;
        recover_installs(&home);
        remove_stale_staging(&home);
        let have = self.installed_packages().map_err(PackageJobError::Failed)?;
        let ships = self.shipped_repositories();
        let known = self.repositories().map_err(|e| PackageJobError::Failed(e.to_string()))?;
        let expected = packages::recorded_keys(&known, &ships, source, &self.packages_install.preinstall_folder);
        let official_name = known.first().map(|r| r.name.clone()).unwrap_or_default();
        let held = self.held_listings().map_err(PackageJobError::Failed)?;
        let asset_versions = asset_versions(&home.join("assets"));
        let keys = RootKeys { trusted, revoked, expected };
        let consent = self.packages_install.app_consent.clone();

        self.packages_install.package_jobs += 1;
        let job_id = self.packages_install.package_jobs;
        let download = Arc::new(Download { at_once: self.packages_install.downloads_at_once, ..Download::default() });
        plan_begins(&download, id.to_owned(), None);
        let shared = Arc::new(Mutex::new(PackageWorkShared {
            job: PackageJob { id: job_id, state: "running".to_owned(), ..PackageJob::default() },
            unpacked: false,
            parts: Vec::new(),
            archive: None,
            models_for_in_repo: false,
            canceled: false,
        }));
        let source_owned = source.to_owned();
        let id_owned = id.to_owned();
        let version_owned = version.to_owned();
        let optional_owned = optional.map(<[String]>::to_vec);
        let locked_owned = locked.to_vec();
        let download_bg = Arc::clone(&download);
        let shared_bg = Arc::clone(&shared);

        self.packages_install.package_work = None;
        let pause_bg = super::InstallPause::new(Arc::clone(&self.shared));
        let handle = thread::spawn(move || {
            let _pause = pause_bg; // dropped as the thread ends, even by a panic
            let mut root_key = String::new();
            let mut chosen = String::new();
            let mut models_for_in_repo = false;
            let mut repository_id = String::new();
            let mut name = String::new();
            let mut claimed = String::new();
            let mut serial = 0u64;
            let this_platform = platform();

            let outcome: Result<Vec<Staged4>, String> = (|| {
                let mut seen = Seen::default();
                let read = read_repository(&source_owned, &download_bg.cancel, &keys, &known, &mut seen);
                root_key = seen.root_key;
                claimed = seen.name;
                let (mut from, index) = read?;
                repository_id = index.repository.clone();
                serial = index.serial;
                if let Some(r) = packages::known_as(&known, &source_owned, &index.root_key) {
                    name = r.name.clone();
                }
                let called = if name.is_empty() { packages::address_of(&source_owned) } else { name.clone() };
                let lists = lists_of(&index, &called, &official_name)?;
                // A folder holding a copy of a repository this device ships (a USB drive, or the packages
                // that come with the app) is recorded as that repository, where updates come from.
                let shipped = if packages::web(&source_owned) { None } else { ships.iter().rfind(|s| s.key == index.root_key) };
                let recorded = shipped.map_or_else(|| packages::address_of(&source_owned), |s| s.address.clone());
                let Some(package) = index.packages.iter().find(|p| p.id == id_owned) else {
                    return Err(format!("no package {id_owned} in {called}"));
                };
                let mut pick = if version_owned.is_empty() {
                    newest_version(package, "", "", &lists, &this_platform)
                } else {
                    package.versions.iter().find(|v| v.version == version_owned)
                };
                if pick.is_none() && version_owned.is_empty() {
                    for v in &package.versions {
                        if pick.is_none_or(|cur| repository::older(&cur.version, &v.version)) {
                            pick = Some(v);
                        }
                    }
                }
                let Some(pick) = pick else {
                    return Err(if version_owned.is_empty() {
                        format!("no version of {id_owned} to install")
                    } else {
                        format!("no version {version_owned} of {id_owned}")
                    });
                };
                let pub_keys = if package.publisher_key.is_empty() { Vec::new() } else { vec![package.publisher_key.clone()] };
                let w = packages::withdrawal(&lists, &id_owned, &pick.version, &pub_keys, &[]);
                if !w.reason.is_empty() {
                    return Err(refuse(packages::withdrawn_saying(&id_owned, &pick.version, &w)));
                }
                let why = repository::incompatible(pick, OSCAIRN_VERSION, &this_platform);
                if !why.is_empty() {
                    return Err(format!("{id_owned} {} cannot be installed here: {why}", pick.version));
                }
                chosen = pick.version.clone();
                if index.format != 2 {
                    return Err("not a usable Oscairn archive: format 3 archives are not supported".to_owned());
                }
                lock_plan(&download_bg).title = PackageJobStep::package(package, pick).label;
                let mut steps = vec![PackageJobStep::package(package, pick)];
                let mut seen = BTreeSet::from([id_owned.clone()]);
                plan_needs(&index, &lists, &this_platform, &have, &pick.dependencies, &mut seen, &mut steps);
                planned(&download_bg, steps);
                let mut ctx = ResolveCtx {
                    from: &mut *from,
                    index: &index,
                    lists: &lists,
                    called: &called,
                    this_platform: &this_platform,
                    have: &have,
                    held: &held,
                    asset_versions: &asset_versions,
                    download: &download_bg,
                    locked: &locked_owned,
                    fetched: Vec::new(),
                    staging_dirs: Vec::new(),
                    order: Vec::new(),
                    chain: vec![id_owned.clone()],
                    planned: BTreeMap::from([(id_owned.clone(), pick.version.clone())]),
                };
                // The cache holds one package's downloads: another's, left by an attempt that failed, go first.
                if !downloads_dir()?.join(format!("manifest-{}", pick.manifest_sha256)).exists() {
                    clear_downloads();
                }
                let res = (|| -> Result<Vec<Staged4>, String> {
                    ctx.fetch(package, pick, optional_owned.as_deref())?;
                    ctx.visit(0)?;
                    let ordered = ctx.stage(&mut known_types()?, &recorded)?;
                    if let Some(mf) = ordered.last().and_then(|x| x.package.manifest.models_for.as_ref()) {
                        models_for_in_repo = index
                            .packages
                            .iter()
                            .find(|p| p.id == mf.id)
                            .is_some_and(|p| newest_version(p, &mf.version, "", &lists, &this_platform).is_some());
                    }
                    Ok(ordered)
                })();
                if res.is_err() {
                    ctx.cleanup();
                }
                res
            })();
            plan_ends(&download_bg, outcome.is_ok() && !download_bg.cancel.load(Ordering::Relaxed));

            let mut guard = shared_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.job.root_key = root_key;
            guard.job.repository = repository_id;
            guard.job.name = name;
            guard.job.claimed_name = claimed;
            guard.job.serial = serial;
            guard.job.package = id_owned;
            guard.job.version = chosen;
            match outcome {
                Ok(ordered) => {
                    guard.parts = ordered;
                    guard.models_for_in_repo = models_for_in_repo;
                    guard.unpacked = true;
                }
                Err(error) => {
                    guard.job.state = "failed".to_owned();
                    if error.starts_with(OTHER_BUILD) {
                        guard.job.reason = "other-build".to_owned();
                    }
                    guard.job.error = error;
                }
            }
            if guard.canceled {
                guard.end_canceled();
            }
        });
        self.packages_install.package_work = Some(PackageWork {
            id: job_id,
            download,
            install: true,
            shared,
            accept_unsigned,
            consent,
            replace,
            thread: Some(handle),
            pause: Some(super::InstallPause::new(Arc::clone(&self.shared))),
        });
        Ok(job_id)
    }

    /// `Session::addPackagePart` (`packages.cpp:693`).
    pub fn add_package_part(&mut self, id: &str, part: &str) -> Result<u64, PackageJobError> {
        let all = self.installed_packages().map_err(PackageJobError::Failed)?;
        let Some(p) = all.iter().find(|x| x.id == id && x.kind == "package") else {
            return Err(PackageJobError::Invalid(format!("no package {id} with parts is installed")));
        };
        if p.repository.is_empty() {
            return Err(PackageJobError::Invalid(format!(
                "{id} was installed from a file: install that file again with {part} chosen"
            )));
        }
        let mut optional = vec![part.to_owned()];
        for q in &p.parts {
            if q.role == "optional" && q.id != part {
                optional.push(q.id.clone());
            }
        }
        self.install_from_repository(&p.repository, id, &p.version, false, false, Some(&optional), &[])
    }

    /// `Session::packageJob` (`packages.cpp:750`).
    pub fn package_job(&mut self, id: u64) -> Result<PackageJob, String> {
        let Some(work) = self.packages_install.package_work.as_mut().filter(|w| w.id == id) else {
            return Err(format!("no package job {id}"));
        };
        let unpacked = {
            let mut guard = work.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let was = guard.unpacked;
            guard.unpacked = false;
            was
        };
        if unpacked {
            let _pause = work.pause.take(); // the audio plays again when this ends, even by a panic
            if let Some(handle) = work.thread.take() {
                let _ = handle.join();
            }
            let shared = Arc::clone(&work.shared);
            let accept_unsigned = work.accept_unsigned;
            let replace = work.replace;
            let consent = work.consent.clone();
            let (parts, archive, repo_name, models_for_in_repo) = {
                let mut guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                (std::mem::take(&mut guard.parts), guard.archive.take(), guard.job.name.clone(), guard.models_for_in_repo)
            };
            let mut done = PackageJob { state: "done".to_owned(), ..PackageJob::default() };
            let mut failed_id = String::new();
            let record_err = |done: &mut PackageJob, err: InstallError| {
                done.state = "failed".to_owned();
                match err {
                    InstallError::CodeRefused(e) => {
                        done.error = e.message;
                        done.reason = e.reason;
                        done.installed.code = e.code;
                    }
                    InstallError::Invalid(m) | InstallError::Failed(m) => {
                        done.error = m;
                    }
                }
            };
            let download = Arc::clone(&work.download);
            if let Some(archive) = archive {
                lock_plan(&download).steps.iter_mut().filter(|s| s.kind == "import").for_each(|s| s.state = "active".to_owned());
                let result = self.finish_archive(archive, parts, accept_unsigned, consent);
                import_ends(&download, result.is_ok());
                match result {
                    Ok(installed) => {
                        done.installed = installed;
                        clear_downloads();
                    }
                    Err(err) => record_err(&mut done, err),
                }
            } else if !parts.is_empty() {
                // Packages with parts (RFC 0050): every package's code judged before anything goes in,
                // then each package it needs, then the package. The yes to unknown code was given for the
                // package shown, so it never covers a package it needs (as an archive's needs, #967).
                let total = parts.len();
                for (idx, x) in parts.iter().enumerate() {
                    let dependency = idx + 1 != total;
                    if done.state != "failed" {
                        if let Err(err) = self.install_staged_parts(
                            &x.package,
                            &x.staged,
                            true,
                            &[],
                            &x.optional,
                            accept_unsigned && !dependency,
                            true,
                            replace && !dependency,
                            None,
                            &consent,
                            false,
                            true,
                        ) {
                            record_err(&mut done, err);
                            failed_id.clone_from(&x.package.manifest.id);
                        }
                    }
                }
                for (idx, x) in parts.into_iter().enumerate() {
                    let dependency = idx + 1 != total;
                    if done.state != "failed" {
                        match self.install_staged_parts(
                            &x.package,
                            &x.staged,
                            true,
                            &[],
                            &x.optional,
                            accept_unsigned && !dependency,
                            false,
                            replace && !dependency,
                            Some(&x.source),
                            &consent,
                            false,
                            true,
                        ) {
                            Ok(installed) => {
                                if dependency {
                                    done.installed
                                        .dependencies
                                        .push((x.package.manifest.id.clone(), x.package.manifest.release.clone()));
                                }
                                done.installed.added = done.installed.added.saturating_add(installed.added);
                                done.installed.skipped = done.installed.skipped.saturating_add(installed.skipped);
                                done.installed.notes.extend(installed.notes);
                                done.installed.code.extend(installed.code);
                                if !dependency {
                                    if let Some(mf_spec) = &x.package.manifest.models_for {
                                        if let Ok(mf) = self.describe_models_for(&mf_spec.id, &mf_spec.version, &x.source, &repo_name, models_for_in_repo) {
                                            if !mf.installed && !mf.warning.is_empty() && !done.installed.notes.contains(&mf.warning) {
                                                done.installed.notes.push(mf.warning.clone());
                                            }
                                            done.installed.models_for = Some(mf);
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                record_err(&mut done, err);
                                failed_id.clone_from(&x.package.manifest.id);
                            }
                        }
                    }
                    let _ = fs::remove_dir_all(&x.into);
                }
                if done.state == "done" {
                    clear_downloads();
                } else {
                    // The package that failed to go in is the step shown failed (else the last), not every step done.
                    let mut plan = lock_plan(&download);
                    let at = plan.steps.iter().position(|s| s.kind == "package" && s.id == failed_id).or_else(|| plan.steps.iter().rposition(|s| s.kind == "package"));
                    if let Some(step) = at.and_then(|i| plan.steps.get_mut(i)) {
                        step.state = "failed".to_owned();
                    }
                }
            }
            let mut job = {
                let mut guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.job.state = done.state;
                guard.job.error = done.error;
                guard.job.reason = done.reason;
                guard.job.installed = done.installed;
                guard.job.clone()
            };
            show_plan(&mut job, &download, false);
            return Ok(job);
        }
        let mut job = work.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner).job.clone();
        if work.install && job.state == "running" {
            job.progress = Some((work.download.here.load(Ordering::Relaxed), work.download.total.load(Ordering::Relaxed)));
        } else {
            work.pause = None; // ended: the audio plays again
        }
        show_plan(&mut job, &work.download, work.pause.is_some());
        Ok(job)
    }

    /// Stops an install the user canceled: nothing is installed and its downloads are removed. One that ended already is
    /// left as it ended, and so is a listing.
    pub fn cancel_package_job(&mut self, id: u64) -> Result<(), String> {
        let Some(work) = self.packages_install.package_work.as_mut().filter(|w| w.id == id) else {
            return Err(format!("no package job {id}"));
        };
        let mut guard = work.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !work.install || guard.job.state != "running" {
            return Ok(());
        }
        guard.canceled = true;
        work.download.cancel.store(true, Ordering::Relaxed);
        if guard.unpacked {
            guard.end_canceled(); // its thread is done; else the thread ends it
            plan_ends(&work.download, false);
        }
        work.pause = None; // its thread holds its own until it stops
        Ok(())
    }

    /// From `service`: a job's thread that ended with nothing left to install, polled or not, holds no pause; one that
    /// panicked is failed (#986).
    pub(super) fn reap_package_work(&mut self) {
        let Some(work) = self.packages_install.package_work.as_mut() else { return };
        if work.pause.is_none() || !work.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return;
        }
        let mut guard = work.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.unpacked {
            return; // `packages.job` installs what it fetched
        }
        let panicked = work.thread.take().is_some_and(|h| h.join().is_err());
        if panicked && guard.job.state == "running" {
            guard.job.state = "failed".to_owned();
            guard.job.error = "the install stopped unexpectedly".to_owned();
            plan_ends(&work.download, false);
        }
        drop(guard);
        work.pause = None;
    }

    /// RFC 0052: describes a model package's soft `modelsFor` relation: whether the target package
    /// is installed, and when not, a short warning and a trusted repository link if one has it.
    pub fn describe_models_for(
        &self,
        id: &str,
        version: &str,
        repo_address: &str,
        repo_name: &str,
        repo_has_it: bool,
    ) -> Result<ModelsFor, String> {
        let installed = package_installed(id, version, "")?;
        if installed {
            return Ok(ModelsFor { id: id.to_owned(), version: version.to_owned(), installed: true, ..ModelsFor::default() });
        }
        let mut repository = String::new();
        let mut repository_name = String::new();
        if repo_has_it && !repo_address.is_empty() {
            repository = repo_address.to_owned();
            repository_name = repo_name.to_owned();
        } else if let Ok(repos) = self.repositories() {
            let kept_dir = data_home()?.join("Repositories");
            for r in repos {
                if !r.enabled || r.key.is_empty() {
                    continue;
                }
                let folder = kept_dir.join(&r.key);
                let Ok(entries) = fs::read_dir(&folder) else { continue };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() || !path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".index.json")) {
                        continue;
                    }
                    if cached_index_has(&path, id, version) {
                        repository = r.address.clone();
                        repository_name = r.name.clone();
                        break;
                    }
                }
                if !repository.is_empty() {
                    break;
                }
            }
        }
        let what = if version.is_empty() { id.to_owned() } else { format!("{id} {version} or later") };
        let tail = if repository.is_empty() {
            String::new()
        } else {
            format!(" (available from {})", if repository_name.is_empty() { &repository } else { &repository_name })
        };
        Ok(ModelsFor {
            id: id.to_owned(),
            version: version.to_owned(),
            installed: false,
            warning: format!("These models are for {what}, which is not installed{tail}"),
            repository,
            repository_name,
        })
    }
}

fn cached_index_has(file: &Path, id: &str, least: &str) -> bool {
    let Ok(bytes) = read_bounded(file, MAX_MANIFEST_BYTES) else { return false };
    if json::preflight(&bytes, 16).is_some() {
        return false;
    }
    let Some(doc) = json::parse(&bytes) else { return false };
    let Some(Value::Array(pkgs)) = doc.member("packages") else { return false };
    for p in pkgs {
        if p.member("id").and_then(|v| match v { Value::String(s) => Some(s.as_str()), _ => None }) != Some(id) {
            continue;
        }
        let Some(Value::Array(vers)) = p.member("versions") else { continue };
        for v in vers {
            let ver = v.member("version").and_then(|x| match x { Value::String(s) => Some(s.as_str()), _ => None }).unwrap_or_default();
            let chan = v.member("channel").and_then(|x| match x { Value::String(s) => Some(s.as_str()), _ => None }).unwrap_or_default();
            let yanked = v.member("yanked").and_then(|x| match x { Value::String(s) => Some(s.as_str()), _ => None }).unwrap_or_default();
            if ver.is_empty() || !yanked.is_empty() || (!chan.is_empty() && chan != "stable") {
                continue;
            }
            if least.is_empty() || !repository::older(ver, least) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn listed(id: &str, name: &str, version: &str, size: u64) -> (repository::Package, repository::Version) {
        let v = repository::Version { version: version.to_owned(), size, ..repository::Version::default() };
        (repository::Package { id: id.to_owned(), name: name.to_owned(), ..repository::Package::default() }, v)
    }

    fn states(d: &Download) -> Vec<String> {
        lock_plan(d).steps.iter().map(|s| format!("{} {} {}", s.kind, s.label, s.state)).collect()
    }

    // #986: the plan first, its packages after it and before the import, each active in turn with its bytes, and a
    // package a manifest named beyond the index added before the import; one planned but not fetched goes at the end.
    #[test]
    fn an_install_plan_goes_step_by_step() {
        let d = Download::default();
        plan_begins(&d, "factory.olib".to_owned(), Some(PackageJobStep { total_bytes: 400, ..PackageJobStep::new("import", "2 Sounds".to_owned()) }));
        let mut job = PackageJob::default();
        show_plan(&mut job, &d, true);
        assert_eq!((job.title.as_str(), job.current_step, job.total_steps, job.percent, job.audio_paused), ("factory.olib", 1, 2, 0, true));
        let ((fm, fm_v), (arp, arp_v), (spare, spare_v)) = (listed("org.fm", "FM", "1.0.0", 1000), listed("org.arp", "", "0.3.2", 0), listed("org.spare", "Spare", "1.0.0", 5));
        planned(&d, vec![PackageJobStep::package(&fm, &fm_v), PackageJobStep::package(&spare, &spare_v)]);
        assert_eq!(states(&d), ["plan Dependency plan done", "package FM pending", "package Spare pending", "import 2 Sounds pending"]);
        assert_eq!(lock_plan(&d).steps[0].detail, "2 packages");

        d.here.store(50, Ordering::Relaxed);
        step_begins(&d, &fm, &fm_v);
        d.here.store(550, Ordering::Relaxed);
        let mut job = PackageJob::default();
        show_plan(&mut job, &d, true);
        assert_eq!((job.steps[1].state.as_str(), job.steps[1].done_bytes, job.current_step), ("active", 500, 2));
        assert_eq!(job.percent, 37, "1 of 4 steps and half of one: 37.5%");
        step_ends(&d, true);
        step_begins(&d, &arp, &arp_v);
        assert_eq!(states(&d)[2], "package org.arp active", "named by its ID when the index gives no name, after the last begun");
        step_ends(&d, true);
        plan_ends(&d, true);
        assert_eq!(states(&d), ["plan Dependency plan done", "package FM done", "package org.arp done", "import 2 Sounds pending"], "Spare was not needed");
        assert_eq!(lock_plan(&d).steps[0].detail, "2 packages", "the count follows what came");
        import_ends(&d, true);
        let mut job = PackageJob::default();
        show_plan(&mut job, &d, false);
        assert_eq!((job.current_step, job.total_steps, job.percent, job.audio_paused), (4, 4, 100, false));
        assert_eq!((job.steps[1].done_bytes, job.steps[3].done_bytes), (1000, 400));
    }

    // A failure or a cancel fails the step under way and leaves the rest as they were; a job with no plan shows none.
    #[test]
    fn a_failed_step_is_marked_and_a_listing_has_no_steps() {
        let d = Download::default();
        plan_begins(&d, "x".to_owned(), None);
        plan_ends(&d, false);
        assert_eq!(states(&d), ["plan Dependency plan failed"]);
        let d = Download::default();
        plan_begins(&d, "x".to_owned(), None);
        let (p, v) = listed("org.p", "P", "1.0.0", 100);
        planned(&d, vec![PackageJobStep::package(&p, &v)]);
        step_begins(&d, &p, &v);
        d.here.store(30, Ordering::Relaxed);
        plan_ends(&d, false);
        let mut job = PackageJob::default();
        show_plan(&mut job, &d, false);
        assert_eq!((job.steps[1].state.as_str(), job.steps[1].done_bytes, job.current_step, job.percent), ("failed", 30, 2, 50));

        let none = Download::default();
        step_begins(&none, &p, &v);
        let mut job = PackageJob::default();
        show_plan(&mut job, &none, true);
        assert!(job.steps.is_empty() && !job.audio_paused && job.total_steps == 0, "a listing has no plan");
        assert_eq!(percent_done(&[]), 0);
    }

    // The plan by the index alone: each package not here, after what needs it, once, at its newest version.
    #[test]
    fn a_plan_walks_the_index_in_fetch_order() {
        let release = |id: &str, version: &str, needs: &[(&str, &str)]| {
            let (mut p, mut v) = listed(id, &id.to_uppercase(), version, 10);
            v.dependencies = needs.iter().map(|(i, l)| ((*i).to_owned(), (*l).to_owned())).collect();
            p.versions.push(v);
            p
        };
        let index = Index {
            packages: vec![
                release("a", "1.0.0", &[("b", "1.0.0"), ("c", "1.0.0")]),
                release("b", "2.0.0", &[("c", "1.0.0"), ("here", "1.0.0")]),
                release("c", "1.0.0", &[("a", "1.0.0")]),
                release("here", "1.0.0", &[]),
                release("old", "1.0.0", &[]),
            ],
            ..Index::default()
        };
        let have = [InstalledPackage { id: "here".to_owned(), version: "1.0.0".to_owned(), ..InstalledPackage::default() }];
        let (mut seen, mut out) = (BTreeSet::from(["root".to_owned()]), Vec::new());
        let needs = [("a".to_owned(), "1.0.0".to_owned()), ("old".to_owned(), "2.0.0".to_owned()), ("gone".to_owned(), String::new())];
        plan_needs(&index, &Lists::default(), &platform(), &have, &needs, &mut seen, &mut out);
        let got: Vec<String> = out.iter().map(|s| format!("{} {} {}", s.label, s.version, s.total_bytes)).collect();
        assert_eq!(got, ["A 1.0.0 10", "B 2.0.0 10", "C 1.0.0 10"], "a cycle, one too old and one not listed are left to the fetch to name");
    }

    // The import names what the archive holds.
    #[test]
    fn an_import_says_what_it_holds() {
        let label = |kinds: &[&str]| import_label(kinds.iter().copied());
        assert_eq!(label(&[]), "Library contents");
        assert_eq!(label(&["setlist"]), "Library contents");
        assert_eq!(label(&["performance", "sound", "sound", "setlist"]), "1 Performance & 2 Sounds");
        assert_eq!(label(&["sound", "sound"]), "2 Sounds");
        assert_eq!(label(&["performance", "performance"]), "2 Performances");
    }

    struct NoFiles;
    impl repository::Source for NoFiles {
        fn read(&mut self, path: &str, _: u64) -> Result<Vec<u8>, String> {
            Err(format!("read {path}"))
        }
        fn fetch(&self, sha256: &str, _: u64, _: &Path, _: &mut dyn FnMut(u64)) -> Result<(), String> {
            Err(format!("fetch {sha256}"))
        }
    }

    // An asset library is looked for only in the releases a package may be installed from, as a package is.
    #[test]
    fn an_asset_library_comes_only_from_a_release_offered_here() {
        let part = repository::Part { kind: "assets".into(), id: "org.example.wave".into(), version: "1".into(), ..repository::Part::default() };
        let release = |version: &str, needs: &str| repository::Version { version: version.into(), needs: needs.into(), parts: vec![part.clone()], ..repository::Version::default() };
        let withdrawn = repository::Revoked { id: "org.example.waves".into(), version: "1".into(), reason: "bad".into(), ..repository::Revoked::default() };
        let lists = Lists { own: vec![repository::Revocations { versions: vec![withdrawn], ..repository::Revocations::default() }], ..Lists::default() };
        let index = Index {
            packages: vec![repository::Package { id: "org.example.waves".into(), versions: vec![release("1", ""), release("2", "99")], ..repository::Package::default() }],
            ..Index::default()
        };
        let (mut from, download, assets) = (NoFiles, Download::default(), BTreeMap::new());
        let mut ctx = ResolveCtx {
            from: &mut from,
            index: &index,
            lists: &lists,
            called: "Shelf",
            this_platform: "linux-aarch64",
            have: &[],
            held: &[],
            asset_versions: &assets,
            download: &download,
            locked: &[],
            fetched: Vec::new(),
            staging_dirs: Vec::new(),
            order: Vec::new(),
            chain: vec!["org.example.synth".into()],
            planned: BTreeMap::new(),
        };
        let refused = ctx.resolve(vec![("org.example.wave".into(), "1".into(), String::new(), true)]).unwrap_err();
        assert_eq!(refused, "org.example.synth needs the asset library org.example.wave 1 or later, which Shelf does not have");
        for d in ctx.staging_dirs {
            let _ = fs::remove_dir_all(d);
        }
    }

    // The reader's own refusals: one for want of room keeps what was downloaded, one of a damaged package does not.
    #[test]
    fn downloads_outlast_a_refusal_for_want_of_room() {
        let home = std::env::temp_dir().join(format!("oscairn-no-room-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("src")).unwrap();
        fs::write(home.join("src/a.wav"), b"sound").unwrap();
        let manifest = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.example.a","name":"A","release":"1.0.0","license":"MIT","dependencies":{{"packages":[]}},"plugins":[],"#,
                r#""parts":[{{"kind":"assets","role":"required","id":"org.example.a.wav","version":"1.0.0","name":"A","license":"MIT","listing":{{"sha256":"{}","size":1}},"installed":1}}]}}"#,
            ),
            "a".repeat(64)
        );
        let manifest = oscairn_package::manifest::Manifest::parse(manifest.as_bytes()).unwrap();
        let file = home.join("a.olib");
        oscairn_package::write::write(&file, &manifest, &[home.join("src")], None).unwrap();
        let full = Selection { room: Some(0), ..Selection::default() };
        let no_room = pkg_read::read(&Container::open(&file).unwrap(), &home.join("into"), &full).err().unwrap();
        assert!(matches!(no_room, oscairn_package::Error::Refused(_)) && !spoils_downloads(&no_room), "{no_room}");

        let mut bytes = fs::read(&file).unwrap();
        let at = bytes.windows(5).position(|w| w == b"sound").unwrap();
        bytes[at] = b'S';
        fs::write(&file, bytes).unwrap();
        let damaged = pkg_read::read(&Container::open(&file).unwrap(), &home.join("into"), &Selection::default()).err().unwrap();
        assert!(spoils_downloads(&damaged), "{damaged}");
        let _ = fs::remove_dir_all(&home);
    }

    // What a package brings is on the drive before any of it is moved to where it is installed: a power cut then leaves no
    // file cut short in an installed library (#862).
    #[test]
    fn a_package_is_on_the_drive_before_it_is_installed() {
        let home = std::env::temp_dir().join(format!("oscairn-stage-flushed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("src")).unwrap();
        fs::write(home.join("src/a.wav"), b"sound").unwrap();
        let manifest = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.example.a","name":"A","release":"1.0.0","license":"MIT","dependencies":{{"packages":[]}},"plugins":[],"#,
                r#""parts":[{{"kind":"assets","role":"required","id":"org.example.a.wav","version":"1.0.0","name":"A","license":"MIT","listing":{{"sha256":"{}","size":1}},"installed":1}}]}}"#,
            ),
            "a".repeat(64)
        );
        let manifest = oscairn_package::manifest::Manifest::parse(manifest.as_bytes()).unwrap();
        let file = home.join("a.olib");
        oscairn_package::write::write(&file, &manifest, &[home.join("src")], None).unwrap();
        let into = home.join("into");
        let package = pkg_read::read(&Container::open(&file).unwrap(), &into, &Selection::default()).unwrap();
        let staged = stage_parts(&package, &into, false, &[]).unwrap();
        let sound = staged.assets[0].root.join("Assets/a.wav");
        assert!(sound.is_file() && crate::files::versions::flushed(&into).contains(&sound), "{}", sound.display());
        let _ = fs::remove_dir_all(&home);
    }

    // #854: who may replace a package's record, case by case.
    #[test]
    fn a_repositorys_record_yields_only_to_its_own_signer() {
        let record = |repository: &str, signers: &[&str], other_build: bool| Recorded {
            package: InstalledPackage { id: "org.a".into(), repository: repository.into(), signers: signers.iter().map(|s| (*s).to_owned()).collect(), other_build, ..InstalledPackage::default() },
            plugins: Vec::new(),
            needs: Vec::new(),
            listings: Vec::new(),
            optional: Vec::new(),
            grants: Vec::new(),
            part_builds: Vec::new(),
        };
        let theirs = [record("https://repo.test", &["aaaa"], false)];
        assert_eq!(record_conflict(&theirs, "org.a", "aaaa"), "", "its own signer");
        assert_eq!(record_conflict(&theirs, "org.b", "bbbb"), "", "another ID");
        let other = record_conflict(&theirs, "org.a", "bbbb");
        assert!(other.contains("from https://repo.test from the key aaaa") && other.contains("signed by bbbb, another publisher"), "{other}");
        assert!(record_conflict(&theirs, "org.a", "unsigned").contains("this package is unsigned"));
        // A file's record, and one that names no signer, hold no one.
        assert_eq!(record_conflict(&[record("", &["aaaa"], false)], "org.a", "bbbb"), "");
        assert_eq!(record_conflict(&[record("https://repo.test", &[], true)], "org.a", "bbbb"), "");
        assert_eq!(record_conflict(&[record("https://repo.test", &[], false)], "org.a", "bbbb"), "");
        // Whichever record of the ID comes first.
        assert!(!record_conflict(&[record("", &[], false), record("https://repo.test", &["aaaa"], false)], "org.a", "bbbb").is_empty());
    }

    // RFC 0048 step 7 (#397): installing a plugin build preserves `ui/<platform>/` beside the bundle
    // with its executable bit set on Unix, and replacing it with a build without UI removes the stale `ui/` folder.
    #[test]
    fn store_build_keeps_ui_module_beside_bundle_with_exec_bit() {
        let home = std::env::temp_dir().join(format!("oscairn-store-ui-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let store_dir = home.join("store");
        let part = home.join("part");
        let bundle = part.join("Synth.clap");
        let ui_dir = part.join("ui/macos-arm64");
        fs::create_dir_all(&ui_dir).unwrap();
        fs::write(&bundle, b"clap-binary").unwrap();
        let ui_bin = ui_dir.join("synth-ui");
        fs::write(&ui_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Start non-executable (0o644) as extracted from an archive without exec bits.
            fs::set_permissions(&ui_bin, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::write(ui_dir.join("theme.json"), b"{}").unwrap();

        store_build_in(
            &store_dir,
            &StoreBuild {
                format: "clap",
                id: "org.example.ui-synth",
                version: "1.0.0",
                name: "UI Synth",
                for_platform: "macos-arm64",
                build: &bundle,
                signatures: &[],
                move_files: false,
                license: "MIT",
                cpu: 0.0,
                memory: 0,
                ui_dir: Some(&ui_dir),
                ui_exec: Some("ui/macos-arm64/synth-ui"),
            },
        )
        .unwrap();

        let installed = store_dir.join("macos-arm64");
        let installed_bin = installed.join("ui/macos-arm64/synth-ui");
        assert_eq!(fs::read(&installed_bin).unwrap(), b"#!/bin/sh\nexit 0\n");
        assert_eq!(fs::read(installed.join("ui/macos-arm64/theme.json")).unwrap(), b"{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&installed_bin).unwrap().permissions().mode() & 0o111, 0, "exec bit set");
        }

        // Replacing with a build that has no UI removes the stale `ui/` folder.
        store_build_in(
            &store_dir,
            &StoreBuild {
                format: "clap",
                id: "org.example.ui-synth",
                version: "1.0.0",
                name: "UI Synth",
                for_platform: "macos-arm64",
                build: &bundle,
                signatures: &[],
                move_files: false,
                license: "MIT",
                cpu: 0.0,
                memory: 0,
                ui_dir: None,
                ui_exec: None,
            },
        )
        .unwrap();
        assert!(!installed.join("ui").exists(), "stale ui/ removed");
        let _ = fs::remove_dir_all(&home);
    }

    // #1037: .olib install reuses an already-installed newer sound-compatible plugin version by default,
    // installs the exact older version side-by-side when `exactVersions: true` or when the newer installed
    // version is NOT sound-compatible.
    #[test]
    fn olib_reuses_compatible_newer_version_and_respects_exact_versions() {
        let home = std::env::temp_dir().join(format!("oscairn-1037-reuse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        crate::files::TEST_DATA_HOME.set(Some(home.clone()));
        struct Reset(PathBuf);
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::files::TEST_DATA_HOME.set(None);
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Reset(home.clone());

        let plat = platform();
        let src = home.join("pkg-src");
        fs::create_dir_all(&src).unwrap();
        let bundle = src.join("Synth.clap");
        fs::write(&bundle, b"clap-v1-binary").unwrap();
        let digest = oscairn_package::write::bundle_digest(&bundle).unwrap();
        let manifest_text = format!(
            concat!(
                r#"{{"format":"oscairn.package","version":4,"id":"org.test.synth","name":"Synth","release":"1.0.0","license":"MIT","dependencies":{{"packages":[]}},"#,
                r#""plugins":[{{"format":"clap","id":"org.test.synth","version":"1.0.0","name":"Synth"}}],"#,
                r#""parts":[{{"kind":"build","role":"required","platform":{plat_q},"license":"MIT","listing":{{"sha256":"{pad}","size":1}},"installed":1,"#,
                r#""builds":[{{"format":"clap","id":"org.test.synth","version":"1.0.0","path":"Synth.clap","sha256":{dig_q},"signatures":[]}}]}}]}}"#,
            ),
            plat_q = quote(&plat),
            pad = "a".repeat(64),
            dig_q = quote(&digest),
        );
        let manifest = oscairn_package::manifest::Manifest::parse(manifest_text.as_bytes()).unwrap();
        let olib = home.join("synth-1.0.0.olib");
        oscairn_package::write::write(&olib, &manifest, std::slice::from_ref(&src), None).unwrap();

        // Install a newer sound-compatible version 1.2.0 in the plugin store.
        let bundle_v2 = home.join("Synth-1.2.0.clap");
        fs::write(&bundle_v2, b"clap-v1.2-binary").unwrap();
        store_build(&StoreBuild {
            format: "clap",
            id: "org.test.synth",
            version: "1.2.0",
            name: "Synth",
            for_platform: &plat,
            build: &bundle_v2,
            signatures: &[],
            move_files: false,
            license: "MIT",
            cpu: 0.0,
            memory: 0,
            ui_dir: None,
            ui_exec: None,
        })
        .unwrap();
        let v12_folder = store_folder("clap", "org.test.synth", "1.2.0").unwrap();
        let mut id12 = read_plugin_identity(&v12_folder);
        id12.opens_state_from = "1.0.0".into();
        write_plugin_identity(&v12_folder, &id12).unwrap();
        write_recorded(&[Recorded {
            package: InstalledPackage { id: "org.test.synth".into(), version: "1.2.0".into(), kind: "plugin".into(), name: "Synth".into(), ..InstalledPackage::default() },
            plugins: vec![("clap".into(), "org.test.synth".into(), "1.2.0".into())],
            needs: Vec::new(),
            listings: Vec::new(),
            optional: Vec::new(),
            grants: Vec::new(),
            part_builds: Vec::new(),
        }])
        .unwrap();

        let mut session = Session::new(48_000.0, 512).unwrap();
        // Default (exact_versions = false): reuses compatible 1.2.0, does NOT install 1.0.0, and does NOT downgrade recorded 1.2.0.
        let res = session.install_archive_choice_exact(olib.to_str().unwrap(), true, &[], None, true, None, false).unwrap();
        assert!(stored_builds("clap", "org.test.synth", "1.0.0").unwrap().is_empty(), "compatible 1.2.0 reused; 1.0.0 skipped");
        assert!(res.notes.iter().any(|n| n.contains("compatible 1.2.0 is already installed")), "notes: {:?}", res.notes);
        let recs = read_recorded().unwrap().0;
        assert_eq!(
            recs.iter().find(|r| r.package.id == "org.test.synth").map(|r| r.package.version.as_str()),
            Some("1.2.0"),
            "skipped build must not downgrade recorded 1.2.0 to 1.0.0"
        );

        // exact_versions = true: installs 1.0.0 side-by-side even though 1.2.0 is compatible.
        session.install_archive_choice_exact(olib.to_str().unwrap(), true, &[], None, true, None, true).unwrap();
        assert!(!stored_builds("clap", "org.test.synth", "1.0.0").unwrap().is_empty(), "exact_versions=true installs 1.0.0 side-by-side");

        // Now replace 1.2.0 with an INCOMPATIBLE 1.3.0 (non-empty soundChanges) and remove 1.0.0.
        let _ = fs::remove_dir_all(store_folder("clap", "org.test.synth", "1.0.0").unwrap());
        let _ = fs::remove_dir_all(&v12_folder);
        store_build(&StoreBuild {
            format: "clap",
            id: "org.test.synth",
            version: "1.3.0",
            name: "Synth",
            for_platform: &plat,
            build: &bundle_v2,
            signatures: &[],
            move_files: false,
            license: "MIT",
            cpu: 0.0,
            memory: 0,
            ui_dir: None,
            ui_exec: None,
        })
        .unwrap();
        let v13_folder = store_folder("clap", "org.test.synth", "1.3.0").unwrap();
        let mut id13 = read_plugin_identity(&v13_folder);
        id13.opens_state_from = "1.0.0".into();
        id13.sound_changes = "New filter model".into();
        write_plugin_identity(&v13_folder, &id13).unwrap();

        // Default (exact_versions = false) with incompatible 1.3.0: installs 1.0.0 side-by-side!
        session.install_archive_choice_exact(olib.to_str().unwrap(), true, &[], None, true, None, false).unwrap();
        assert!(!stored_builds("clap", "org.test.synth", "1.0.0").unwrap().is_empty(), "incompatible 1.3.0 does not block 1.0.0 side-by-side");
    }

    // #1037: exporting with `pinPluginVersions: true` sets `maxVersion == version` on exported plugin package dependencies,
    // while `pinPluginVersions: false` leaves `maxVersion` empty.
    #[test]
    fn export_pins_plugin_versions_only_when_requested() {
        let home = std::env::temp_dir().join(format!("oscairn-1037-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        crate::files::TEST_DATA_HOME.set(Some(home.clone()));
        struct Reset(PathBuf);
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::files::TEST_DATA_HOME.set(None);
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _guard = Reset(home.clone());

        let plat = platform();
        let bundle = home.join("Synth.clap");
        fs::write(&bundle, b"clap-v1-binary").unwrap();
        store_build(&StoreBuild {
            format: "clap",
            id: "org.test.synth",
            version: "1.0.0",
            name: "Synth",
            for_platform: &plat,
            build: &bundle,
            signatures: &[],
            move_files: false,
            license: "MIT",
            cpu: 0.0,
            memory: 0,
            ui_dir: None,
            ui_exec: None,
        })
        .unwrap();
        // Record a package holding that plugin so export emits it in dependencies.packages.
        write_recorded(&[Recorded {
            package: InstalledPackage {
                id: "org.test.synth-pkg".into(),
                version: "1.0.0".into(),
                kind: "plugin".into(),
                repository: "https://packages.oscairn.org".into(),
                name: "Synth".into(),
                ..InstalledPackage::default()
            },
            plugins: vec![("clap".into(), "org.test.synth".into(), "1.0.0".into())],
            needs: Vec::new(),
            listings: Vec::new(),
            optional: Vec::new(),
            grants: Vec::new(),
            part_builds: Vec::new(),
        }])
        .unwrap();

        // Write a minimal Sound in the user library referencing org.test.synth 1.0.0.
        let sound_dir = home.join("Sounds").join("Lead.osound");
        fs::create_dir_all(&sound_dir).unwrap();
        let sound_doc = r#"{"format":"oscairn.sound","version":9,"info":{"id":"snd-1","name":"Lead","description":"","tags":[],"color":"","revision":"1","created":"2026-01-01T00:00:00Z","modified":"2026-01-01T00:00:00Z"},"dependencies":{"items":[]},"lock":{"plugins":[]},"nodes":[{"id":1,"name":"Synth","plugin":{"format":"clap","id":"org.test.synth","version":"1.0.0","pathHint":""},"bypass":false,"parameters":{}}],"wires":[],"controls":[],"assignments":[]}"#;
        fs::write(sound_dir.join("sound.json"), sound_doc).unwrap();

        let mut session = Session::new(48_000.0, 512).unwrap();
        let unpinned = home.join("unpinned.olib");
        session.export_library_item_with_pin("snd-1", unpinned.to_str().unwrap(), false, &Default::default(), false).unwrap();
        let m_unpinned = open_package4(&unpinned).unwrap().unwrap().manifest;
        assert_eq!(m_unpinned.dependencies.len(), 1);
        assert_eq!(m_unpinned.dependencies[0].id, "org.test.synth-pkg");
        assert_eq!(m_unpinned.dependencies[0].version, "1.0.0");
        assert_eq!(m_unpinned.dependencies[0].max_version, "", "unpinned export leaves maxVersion empty");

        let pinned = home.join("pinned.olib");
        session.export_library_item_with_pin("snd-1", pinned.to_str().unwrap(), false, &Default::default(), true).unwrap();
        let m_pinned = open_package4(&pinned).unwrap().unwrap().manifest;
        assert_eq!(m_pinned.dependencies.len(), 1);
        assert_eq!(m_pinned.dependencies[0].id, "org.test.synth-pkg");
        assert_eq!(m_pinned.dependencies[0].version, "1.0.0");
        assert_eq!(m_pinned.dependencies[0].max_version, "1.0.0", "pinned export sets maxVersion == version");

        // Round-trip: installing `pinned.olib` with exact_versions=false while compatible 1.2.0 is installed
        // must still install the pinned 1.0.0 side-by-side instead of reusing 1.2.0.
        let _ = fs::remove_dir_all(store_folder("clap", "org.test.synth", "1.0.0").unwrap());
        let bundle_v12 = home.join("Synth-1.2.0.clap");
        fs::write(&bundle_v12, b"clap-v1.2-binary").unwrap();
        store_build(&StoreBuild {
            format: "clap",
            id: "org.test.synth",
            version: "1.2.0",
            name: "Synth",
            for_platform: &plat,
            build: &bundle_v12,
            signatures: &[],
            move_files: false,
            license: "MIT",
            cpu: 0.0,
            memory: 0,
            ui_dir: None,
            ui_exec: None,
        })
        .unwrap();
        let v12_folder = store_folder("clap", "org.test.synth", "1.2.0").unwrap();
        let mut id12 = read_plugin_identity(&v12_folder);
        id12.opens_state_from = "1.0.0".into();
        write_plugin_identity(&v12_folder, &id12).unwrap();
        session.install_archive_choice_exact(pinned.to_str().unwrap(), true, &[], None, true, None, false).unwrap();
        assert!(!stored_builds("clap", "org.test.synth", "1.0.0").unwrap().is_empty(), "pinned export installs 1.0.0 even when exact_versions=false");
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Moving library items to a newer installed version of a plugin (RFC 0043 step 2), ported from
//! `core/control/src/versions.cpp`: planning, background move jobs, atomic journaled folder swaps,
//! crash recovery, listing kept moves, undoing, and forgetting.
//!
//! `useVersion` wires `worker_host` (`load_in_worker`) for isolated offline plugin builds. All
//! validation, claims, lock/document rewriting for non-engine shared nodes, staging, journaling,
//! atomic swaps, recovery, listing, undo, and forget match the C++ bit-for-bit.

use super::Session;
use clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN;
use crate::files::info::{content_hash_file, read_info, read_info_file, write_info};
use crate::files::item_types::{self, ItemType};
use crate::files::library::{random_id, remove_stale_staging, staging_folder, ItemListing, LibraryItem};
use crate::files::repository::older;
use crate::files::setlist::setlist_performances;
use crate::files::versions::{
    self as fv, inside_data, read_journal, remove_move_dir, settle_swap, settle_undo, stored_builds, write_journal, Journal, JournalItem,
    MovesLock, PluginVersion, VersionClaim,
};
use crate::files::{data_home, write_atomically};
use crate::json::{quote, Value};
use oscairn_engine_core::graph::Host;
use oscairn_package::rules::platform;
use oscairn_package::write::bundle_digest;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

const MOST_ITEMS: usize = 10_000; // a plan's items at most (RFC 0043's security table)

/// Errors from `versions.*` operations, distinguishing `-32602`, `-32007` (busy), and `-32005`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VersionError {
    Invalid(String),
    Busy(String),
    Failed(String),
}

/// Which library items `versions.plan` inspects (`Control::VersionScope`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionScope {
    pub items: Vec<String>,
    pub library: String,
    pub setlist: String,
    pub all: bool,
}

/// A parameter whose value differs in the new version (`Control::VersionChange`).
#[derive(Clone, Debug, PartialEq)]
pub struct VersionChange {
    pub node: String,
    pub name: String,
    pub param: u32,
    pub before: Option<f64>,
    pub after: Option<f64>,
}

/// The result of `parts.useVersion` (`Control::VersionUsed`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionUsed {
    pub revision: u64,
    pub changes: Vec<VersionChange>,
}

/// One model change in a version plan or move job (`Control::VersionModel`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionModel {
    pub node: String,
    pub picker: String,
    pub type_: String,
    pub id: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// One item in a version plan or move job (`Control::VersionItem`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub reason: String,
    pub locked: bool,
    pub nodes: u32,
    pub changes: Vec<VersionChange>,
    pub models: Vec<VersionModel>,
}

/// Status and results of a version plan or move job (`Control::VersionJob`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionJob {
    pub id: u64,
    pub state: String,
    pub error: String,
    pub move_id: String,
    pub checked: u32,
    pub total: u32,
    pub items: Vec<VersionItem>,
    pub claim: Option<VersionClaim>,
    /// What became of the old version, when `plugins.upgradeItems` was asked to remove it.
    pub pruned: Option<super::Pruned>,
}

/// A kept move listed by `versions.moves` (`Control::VersionMove`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionMove {
    pub move_id: String,
    pub date: String,
    pub plugin: PluginVersion,
    pub to: String,
    pub items: Vec<String>,
    pub undoable: bool,
}

/// One item reported by `versions.undo` (`Control::VersionUndone`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionUndone {
    pub id: String,
    pub saved_since: bool,
}

/// Version-move job state stored on `Session`.
#[derive(Default)]
pub(super) struct State {
    work: Option<OwnWork>,
    jobs: u64,
    /// The version `plugins.upgradeItems` asked to remove once this job is done.
    pub(super) prune: Option<(u64, PluginVersion)>,
    /// Optional worker program override (mirrors `placementPolicy().worker` for tests/callers).
    worker: String,
}

struct Target {
    plugin: PluginVersion,
    to: String,
    build: PathBuf,
    old: Option<PathBuf>,
    lock: Vec<String>,
    claimed: bool,
    do_move: bool,
    worker: String,
    types: Vec<ItemType>,
    home: PathBuf,
    rate: f64,
    frames: u32,
    assets: crate::sys::Assets,
    item_listing: Option<&'static ItemListing>,
}

struct VersionTemp(PathBuf);
impl VersionTemp {
    fn new() -> Result<Self, VersionError> {
        let path = std::env::temp_dir().join(format!("oscairn-use-version-{}", random_id()));
        std::fs::create_dir(&path).map_err(|e| VersionError::Failed(e.to_string()))?;
        Ok(VersionTemp(path))
    }
}
impl Drop for VersionTemp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Checked {
    item: VersionItem,
    copy: PathBuf,
    was: String,
    wrote: String,
    path: PathBuf,
    inside: String,
}

struct JobShared {
    job: VersionJob,
    checked: Vec<Checked>,
    finished: bool,
}

/// The job's worker processes, so a cancel can end the one an item waits on.
#[derive(Default)]
struct Watch {
    cancel: AtomicBool,
    pids: Mutex<BTreeSet<i64>>,
}

impl Watch {
    fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        for &pid in lock_unpoisoned(&self.pids).iter() {
            oscairn_engine_core::kill_worker(pid);
        }
    }
}

/// A build opened in a worker of its own, offline; while the job holds it, a cancel can kill it.
struct Opened<'a> {
    host: oscairn_engine_core::graph::Host,
    _watched: Watched<'a>, // after the host, so until it is gone
}

struct Watched<'a> {
    watch: &'a Watch,
    pid: i64,
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        lock_unpoisoned(&self.watch.pids).remove(&self.pid);
    }
}

struct VersionWork {
    id: u64,
    shared: Mutex<JobShared>,
    /// Control-thread flag: the copies are in place (or given up).
    swapped: AtomicBool,
    target: Target,
    stage: PathBuf,
    watch: Arc<Watch>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// The Session's own hold of its job: canceled and waited for as it goes (C++ ~VersionWork). The job's thread holds the work too,
/// so the work's own Drop could run on that thread, which cannot wait for itself.
struct OwnWork(Arc<VersionWork>);

impl Drop for OwnWork {
    fn drop(&mut self) {
        self.0.watch.stop(); // an item waiting on a worker fails at once
        if let Some(handle) = lock_unpoisoned(&self.0.thread).take() {
            let _ = handle.join();
        }
        if !self.0.stage.as_os_str().is_empty() {
            fv::remove_all(&self.0.stage);
        }
    }
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn map_journal_err(move_id: &str, err: String) -> VersionError {
    if err == format!("no move {move_id}") {
        VersionError::Invalid(err)
    } else {
        VersionError::Failed(err)
    }
}

/// Format the current UTC time as `YYYY-MM-DDTHH:MM:SSZ` (matching `gmtime_r` + `strftime`).
fn utc_date() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Locate the isolated plugin worker program, matching `isolatedWorker()` in `versions.cpp`.
fn isolated_worker(override_worker: &str) -> String {
    if !override_worker.is_empty() {
        return override_worker.to_owned();
    }
    let program = if cfg!(windows) { "oscairn-plugin-worker.exe" } else { "oscairn-plugin-worker" };
    if let Ok(self_exe) = std::env::current_exe() {
        if let Some(parent) = self_exe.parent() {
            let candidate = parent.join(program);
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    if let Some(compiled) = option_env!("OSCAIRN_VERSIONS_WORKER") {
        if !compiled.is_empty() && Path::new(compiled).is_file() {
            return compiled.to_owned();
        }
    }
    String::new()
}

fn same_drive(folder_parent: &Path, home: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(folder_parent), std::fs::metadata(home)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        let root = |p: &Path| {
            std::fs::canonicalize(p).ok().and_then(|c| match c.components().next() {
                Some(Component::Prefix(pre)) => Some(pre.as_os_str().to_owned()),
                _ => None,
            })
        };
        match (root(folder_parent), root(home)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (folder_parent, home);
        false
    }
}

/// Files and folders alone: a link would be read, and its target copied into the item, wherever it leads; reading a pipe waits.
fn plain_files(folder: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot read {}: {e}", folder.display());
    if !std::fs::symlink_metadata(folder).map_err(failed)?.is_dir() {
        return Err(format!("{} is not a plain folder", folder.display()));
    }
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() {
            plain_files(&entry.path())?;
        } else if !kind.is_file() {
            return Err(format!("{} is a link or a special file, which a move does not follow", entry.path().display()));
        }
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("cannot read {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", src.display()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| format!("cannot inspect {}: {e}", from.display()))?;
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
        }
    }
    Ok(())
}
fn asset_table(t: &Target) -> Option<oscairn_clap_host::oscairn_clap_assets> {
    let null = std::ptr::null_mut();
    let mut table = t.assets.0.unwrap_or(oscairn_clap_host::oscairn_clap_assets {
        context: null,
        resolve: None,
        library_root: None,
        create: None,
        resolve_sample: None,
        items_context: null,
        items: None,
    });
    if let Some(listing) = t.item_listing {
        table.items_context = std::ptr::from_ref(listing).cast_mut().cast();
        table.items = Some(crate::asset_store::list_items);
    }
    Some(table)
}

fn open_host<'a>(t: &Target, build: &Path, watch: &'a Watch) -> Result<Opened<'a>, String> {
    if watch.cancel.load(Ordering::SeqCst) {
        return Err("canceled".into());
    }
    let mut policy = oscairn_engine_core::placement_policy();
    policy.worker = t.worker.clone();
    let assets = asset_table(t);
    let worker = oscairn_engine_core::load_in_worker(
        &policy,
        build.to_string_lossy().as_ref(),
        &t.plugin.id,
        t.rate,
        t.frames,
        true,
        0,
        assets,
    )
    .map_err(|f| f.message)?;
    let pid = worker.worker_pid();
    lock_unpoisoned(&watch.pids).insert(pid);
    let _watched = Watched { watch, pid };
    if watch.cancel.load(Ordering::SeqCst) {
        oscairn_engine_core::kill_worker(pid);
    }
    let host = oscairn_engine_core::graph::Host::wrap(
        oscairn_engine_core::plugin::Plugin::Worker(Box::new(worker)),
        t.rate,
        t.frames,
    );
    host.set_assets(assets);
    Ok(Opened { host, _watched })
}

fn whole(v: Option<&Value>) -> u32 {
    let Some(Value::Number(number)) = v else { return 0; };
    // Match versions.cpp:64: strtoul's base-10 prefix, then the uint32_t cast.
    let bytes = number.as_bytes();
    let (at, negative) = match bytes.first() {
        Some(b'-') => (1, true),
        Some(b'+') => (1, false),
        _ => (0, false),
    };
    let mut value = 0u64;
    let mut digits = false;
    let mut overflow = false;
    for &byte in bytes.iter().skip(at) {
        if !byte.is_ascii_digit() {
            break;
        }
        digits = true;
        let Some(next) = value.checked_mul(10).and_then(|n| n.checked_add(u64::from(byte - b'0'))) else {
            overflow = true;
            break;
        };
        value = next;
    }
    if !digits {
        return 0;
    }
    if overflow {
        return u32::MAX;
    }
    if negative { value.wrapping_neg() as u32 } else { value as u32 }
}

fn saved_ports(list: Option<&Value>) -> Vec<(u32, u32, u32)> {
    fv::elements(list)
        .iter()
        .map(|v| (whole(v.member("id")), whole(v.member("channels")), whole(v.member("flags"))))
        .collect()
}

fn ports_json(ports: &[(u32, u32, u32)]) -> String {
    let items: Vec<String> = ports
        .iter()
        .map(|(id, channels, flags)| format!(r#"{{"id":{id},"channels":{channels},"flags":{flags}}}"#))
        .collect();
    format!("[{}]", items.join(","))
}

/// Whether `new` audio ports can replace `old` for a node whose `wired` port IDs are connected:
/// every main port (or port 0 if none is flagged main) and every wired port must stay with the
/// same ID, channel count, and main role; adding optional ports or dropping unwired non-main
/// ports is allowed.
pub(crate) fn compatible_ports(old: &[(u32, u32, u32)], new: &[(u32, u32, u32)], wired: &BTreeSet<u32>) -> bool {
    let old_has_main = old.iter().any(|p| p.2 & CLAP_AUDIO_PORT_IS_MAIN != 0);
    let new_has_main = new.iter().any(|q| q.2 & CLAP_AUDIO_PORT_IS_MAIN != 0);
    let is_main = |idx: usize, flags: u32, has_main: bool| {
        if has_main { flags & CLAP_AUDIO_PORT_IS_MAIN != 0 } else { idx == 0 }
    };
    let matches = |old_idx: usize, p: &(u32, u32, u32)| {
        let old_main = is_main(old_idx, p.2, old_has_main);
        new.iter().enumerate().any(|(new_idx, q)| {
            q.0 == p.0
                && q.1 == p.1
                && is_main(new_idx, q.2, new_has_main) == old_main
                && (p.2 & CLAP_AUDIO_PORT_IS_MAIN == 0 || q.2 & CLAP_AUDIO_PORT_IS_MAIN != 0)
        })
    };
    for (i, p) in old.iter().enumerate() {
        if is_main(i, p.2, old_has_main) && !matches(i, p) {
            return false;
        }
    }
    for &port_id in wired {
        let Some((i, p)) = old.iter().enumerate().find(|(_, p)| p.0 == port_id) else {
            return false;
        };
        if !matches(i, p) {
            return false;
        }
    }
    true
}

/// Audio port IDs wired to (`inputs`) or from (`outputs`) node `key` in a saved document.
pub(crate) fn wired_audio_ports_in_doc(doc: &Value, key: &str) -> (BTreeSet<u32>, BTreeSet<u32>) {
    let (mut inputs, mut outputs) = (BTreeSet::new(), BTreeSet::new());
    let mut record = |wire: &Value| {
        if fv::text(wire.member("kind")) != "audio" {
            return;
        }
        if fv::text(wire.member("to")) == key {
            inputs.insert(whole(wire.member("toPort")));
        }
        if fv::text(wire.member("from")) == key {
            outputs.insert(whole(wire.member("fromPort")));
        }
    };
    for wire in fv::elements(doc.member("wires")) {
        record(wire);
    }
    for scene in fv::elements(doc.member("scenes")) {
        for wire in fv::elements(scene.member("wires")) {
            record(wire);
        }
        for wire in fv::elements(scene.member("offWires")) {
            record(wire);
        }
    }
    (inputs, outputs)
}

fn values(host: &oscairn_engine_core::graph::Host) -> BTreeMap<u32, (String, f64)> {
    host.parameters(|parameters| {
        parameters
            .iter()
            .map(|p| (p.id, (p.name.to_string_lossy().into_owned(), host.parameter_value(p.id))))
            .collect()
    })
}

/// Picker ID to item type, from oscairn::layoutPickers' reading of the build's layouts (as the C++ pickerTypes).
fn picker_types(build: &Path, plugin: &str) -> BTreeMap<String, String> {
    super::item_choice::layout_pickers(build, plugin).into_iter().map(|p| (p.id, p.kind)).collect()
}

fn compare_models(
    older: &oscairn_engine_core::graph::Host,
    newer: &oscairn_engine_core::graph::Host,
    node: &str,
    old_pickers: &BTreeMap<String, String>,
    new_pickers: &BTreeMap<String, String>,
    out: &mut Vec<VersionModel>,
) -> Result<(), String> {
    let ids: BTreeSet<String> = old_pickers.keys().chain(new_pickers.keys()).cloned().collect();
    for picker in ids {
        let old = old_pickers.get(&picker);
        let now = new_pickers.get(&picker);
        let before_choice = match old {
            Some(_) => older.get_item(&picker).map_err(|f| f.message)?,
            None => None,
        };
        let after_choice = match now {
            Some(_) => newer.get_item(&picker).map_err(|f| f.message)?,
            None => None,
        };
        let before = before_choice.as_ref().map(|choice| choice.1.clone());
        let after = after_choice.as_ref().map(|choice| choice.1.clone());
        // The same contents under another id are the same model (RFC 0052's load rule, step 2).
        if old.is_some() && now.is_some() && old == now && before == after {
            continue;
        }
        if before.is_none() && after.is_none() {
            continue; // a picker added or removed with nothing chosen changes no model
        }
        let type_ = now.or(old).cloned().unwrap_or_default();
        let id = before_choice
            .as_ref()
            .or(after_choice.as_ref())
            .map(|choice| choice.0.clone())
            .unwrap_or_default();
        out.push(VersionModel {
            node: node.to_owned(),
            picker,
            type_,
            id,
            before,
            after,
        });
    }
    Ok(())
}

/// Whether a move keeps a saved item choice (RFC 0052): its picker is in the new version, of the same type, and its value
/// is one the picker's filter parameter still takes.
fn keeps_choice(choice: &Value, pickers: &[super::item_choice::LayoutPicker], newer: &oscairn_engine_core::graph::Host) -> bool {
    let id = fv::text(choice.member("picker"));
    let Some(picker) = pickers.iter().find(|p| p.id == id) else { return false };
    if picker.kind != fv::text(choice.member("type")) {
        return false;
    }
    if picker.param == u32::MAX {
        return true; // no filter
    }
    let Some(Value::Number(value)) = choice.member("value") else { return false };
    let Ok(value) = value.parse::<f64>() else { return false };
    newer.parameters(|ps| ps.iter().find(|p| p.id == picker.param).is_some_and(|p| value >= p.minimum && value <= p.maximum))
}

/// Write a parsed JSON document minified, replacing exact nodes keyed by pointer address.
fn write_with(out: &mut String, v: &Value, with: &BTreeMap<usize, String>) {
    let key = (v as *const Value) as usize;
    if let Some(replacement) = with.get(&key) {
        out.push_str(replacement);
        return;
    }
    match v {
        Value::String(s) => out.push_str(&quote(s)),
        Value::Number(n) => out.push_str(n),
        Value::Object(members) => {
            out.push('{');
            for (i, (k, val)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&quote(k));
                out.push(':');
                write_with(out, val, with);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, val) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_with(out, val, with);
            }
            out.push(']');
        }
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Null => out.push_str("null"),
    }
}

fn check_item(item: &LibraryItem, t: &Target, copy: &Path, watch: &Watch) -> Result<Option<Checked>, String> {
    let mut out = Checked {
        item: VersionItem { id: item.id.clone(), name: item.name.clone(), kind: item.kind.clone(), ..VersionItem::default() },
        copy: PathBuf::new(),
        was: String::new(),
        wrote: String::new(),
        path: PathBuf::new(),
        inside: String::new(),
    };
    let Some(ty) = item_types::item_type(&t.types, &item.kind) else { return Ok(None) };
    if ty.document.is_empty() {
        return Ok(None);
    }
    let folder = PathBuf::from(&item.path);
    let Ok(source) = fv::slurp(&folder.join(&ty.document)) else { return Ok(None) };
    let doc = fv::parse(&source)?;
    let mut using = Vec::new();
    for node in fv::elements(doc.member("nodes")) {
        let plugin = node.member("plugin");
        if fv::text(plugin.and_then(|p| p.member("format"))) == t.plugin.format
            && fv::text(plugin.and_then(|p| p.member("id"))) == t.plugin.id
            && fv::text(plugin.and_then(|p| p.member("version"))) == t.plugin.version
        {
            using.push(node);
        }
    }
    if using.is_empty() {
        return Ok(None);
    }
    out.item.nodes = using.len() as u32;
    out.item.locked = !item.library.is_empty() || item.read_only || item.in_place;
    if out.item.locked {
        out.item.status = "locked".into();
        return Ok(Some(out));
    }
    out.path = folder.clone();
    let work = (|| -> Result<(), String> {
        let parent = folder.parent().unwrap_or_else(|| Path::new(""));
        if !same_drive(parent, &t.home) {
            return Err("its folder is on another drive than the data folder, where a move keeps the item as it was".into());
        }
        out.inside = inside_data(&folder);
        if out.inside.is_empty() {
            return Err("its folder is outside the data folder, where a move keeps the item as it was".into());
        }
        plain_files(&folder)?;
        out.was = read_info(&source, &ty.format, true, &t.types)?.revision;
        let base = if t.do_move { copy } else { &folder };
        if t.do_move {
            copy_dir_recursive(&folder, copy)?;
        }
        let new_pickers = match &t.old {
            Some(_) => picker_types(&t.build, &t.plugin.id),
            None => BTreeMap::new(),
        };
        let old_pickers = match &t.old {
            Some(old) => picker_types(old, &t.plugin.id),
            None => BTreeMap::new(),
        };
        let mut with: BTreeMap<usize, String> = BTreeMap::new();
        let mut engine_notes: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        // RFC 0052: the pickers the new version's layouts still have, whose itemChoices the move keeps.
        let pickers = if t.do_move { super::item_choice::layout_pickers(&t.build, &t.plugin.id) } else { Vec::new() };
        let mut choices_dropped = false;
        for node in &using {
            let key = fv::text(node.member("key"));
            if key.is_empty() || key.contains(['/', '\\', ':', '\0']) || key.starts_with('.') {
                return Err("a node's key is not a plain name".into());
            }
            let sound = node.member("sound");
            let shared = sound.is_some_and(|s| !matches!(s, Value::Null));
            let dir = if !shared {
                base.join("nodes").join(&key)
            } else if fv::text(node.member("engine")) == key {
                base.join("nodes").join(&key).join("engine")
            } else {
                PathBuf::new()
            };
            if watch.cancel.load(Ordering::SeqCst) {
                return Err("canceled".into());
            }
            if !dir.as_os_str().is_empty() {
                let name = fv::text(node.member("name"));
                let opened = open_host(t, &t.build, watch)?;
                let fresh = &opened.host;
                let inputs = fresh.ports(true, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
                let outputs = fresh.ports(false, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
                let old_inputs = saved_ports(node.member("inputs"));
                let old_outputs = saved_ports(node.member("outputs"));
                let old_note_inputs = whole(node.member("noteInputs"));
                let old_note_outputs = whole(node.member("noteOutputs"));
                let new_note_inputs = fresh.note_input_ports();
                let new_note_outputs = fresh.note_output_ports();
                if new_note_inputs < old_note_inputs || new_note_outputs < old_note_outputs {
                    return Err(format!("{name}: its audio or note ports are not the same in {}", t.to));
                }
                if shared {
                    engine_notes.insert(key.clone(), (new_note_inputs, new_note_outputs));
                } else {
                    let (wired_inputs, wired_outputs) = wired_audio_ports_in_doc(&doc, &key);
                    if !compatible_ports(&old_inputs, &inputs, &wired_inputs)
                        || !compatible_ports(&old_outputs, &outputs, &wired_outputs)
                    {
                        return Err(format!("{name}: its audio or note ports are not the same in {}", t.to));
                    }
                }
                fresh.load_snapshot(dir.to_string_lossy().as_ref()).map_err(|e| {
                    format!("{name}: its saved state does not open in {} ({})", t.to, e.message)
                })?;
                let after = values(fresh);
                if let Some(old_build) = &t.old {
                    let opened_old = open_host(t, old_build, watch)?;
                    let older = &opened_old.host;
                    older.load_snapshot(dir.to_string_lossy().as_ref()).map_err(|e| {
                        format!("{name}: {} itself does not open its saved state ({})", t.plugin.version, e.message)
                    })?;
                    let before = values(older);
                    for (id, (parameter, before_value)) in &before {
                        match after.get(id) {
                            None => out.item.changes.push(VersionChange {
                                node: key.clone(),
                                name: parameter.clone(),
                                param: *id,
                                before: Some(*before_value),
                                after: None,
                            }),
                            Some((_, after_value)) if (after_value - before_value).abs() > 1e-9 => {
                                out.item.changes.push(VersionChange {
                                    node: key.clone(),
                                    name: parameter.clone(),
                                    param: *id,
                                    before: Some(*before_value),
                                    after: Some(*after_value),
                                })
                            }
                            _ => {}
                        }
                    }
                    for (id, (parameter, after_value)) in &after {
                        if !before.contains_key(id) {
                            out.item.changes.push(VersionChange {
                                node: key.clone(),
                                name: parameter.clone(),
                                param: *id,
                                before: None,
                                after: Some(*after_value),
                            });
                        }
                    }
                    compare_models(older, fresh, &key, &old_pickers, &new_pickers, &mut out.item.models)?;
                }
                if let Some(choices) = node.member("itemChoices").filter(|_| t.do_move) {
                    let mut kept = Vec::new();
                    for c in fv::elements(Some(choices)) {
                        if keeps_choice(c, &pickers, fresh) {
                            let mut text = String::new();
                            write_with(&mut text, c, &BTreeMap::new());
                            kept.push(text);
                        } else {
                            choices_dropped = true;
                        }
                    }
                    with.insert((choices as *const Value) as usize, format!("[{}]", kept.join(",")));
                }
                if t.do_move {
                    if !shared {
                        if let Some(v) = node.member("inputs").filter(|_| old_inputs != inputs) {
                            with.insert((v as *const Value) as usize, ports_json(&inputs));
                        }
                        if let Some(v) = node.member("outputs").filter(|_| old_outputs != outputs) {
                            with.insert((v as *const Value) as usize, ports_json(&outputs));
                        }
                    }
                    if let Some(v) = node.member("noteInputs").filter(|_| old_note_inputs != new_note_inputs) {
                        with.insert((v as *const Value) as usize, new_note_inputs.to_string());
                    }
                    if let Some(v) = node.member("noteOutputs").filter(|_| old_note_outputs != new_note_outputs) {
                        with.insert((v as *const Value) as usize, new_note_outputs.to_string());
                    }
                    let written = dir
                        .parent()
                        .unwrap_or_else(|| Path::new(""))
                        .join(format!(".{}.moved", dir.file_name().unwrap_or_default().to_string_lossy()));
                    fv::remove_all(&written);
                    fresh.save_snapshot(written.to_string_lossy().as_ref()).map_err(|e| e.message)?;
                    // In the staged copy, which nothing reads after a cut: the item itself stays until the swap.
                    fv::remove_all(&dir);
                    std::fs::rename(&written, &dir).map_err(|e| e.to_string())?;
                }
            }
            if let Some(plugin) = node.member("plugin") {
                with.insert(
                    (plugin as *const Value) as usize,
                    format!(
                        "{{\"format\":{},\"id\":{},\"version\":{},\"pathHint\":{}}}",
                        quote(&t.plugin.format),
                        quote(&t.plugin.id),
                        quote(&t.to),
                        quote(&t.build.to_string_lossy())
                    ),
                );
            }
        }
        for node in &using {
            let key = fv::text(node.member("key"));
            let engine = fv::text(node.member("engine"));
            let shared = node.member("sound").is_some_and(|s| !matches!(s, Value::Null));
            if !shared || engine == key {
                continue;
            }
            let Some(&(new_note_inputs, new_note_outputs)) = engine_notes.get(&engine) else {
                continue;
            };
            let old_note_inputs = whole(node.member("noteInputs"));
            let old_note_outputs = whole(node.member("noteOutputs"));
            if new_note_inputs < old_note_inputs || new_note_outputs < old_note_outputs {
                let name = fv::text(node.member("name"));
                return Err(format!("{name}: its audio or note ports are not the same in {}", t.to));
            }
            if t.do_move {
                if let Some(v) = node.member("noteInputs").filter(|_| old_note_inputs != new_note_inputs) {
                    with.insert((v as *const Value) as usize, new_note_inputs.to_string());
                }
                if let Some(v) = node.member("noteOutputs").filter(|_| old_note_outputs != new_note_outputs) {
                    with.insert((v as *const Value) as usize, new_note_outputs.to_string());
                }
            }
        }
        out.item.status = if !t.claimed {
            "noClaim".into()
        } else if out.item.changes.is_empty() && out.item.models.is_empty() {
            "movable".into()
        } else {
            "changed".into()
        };
        if !t.do_move {
            return Ok(());
        }
        let lock = doc.member("lock");
        let mut entries = String::new();
        for e in fv::elements(lock.and_then(|l| l.member("plugins"))) {
            let version = fv::text(e.member("version"));
            if fv::text(e.member("format")) == t.plugin.format
                && fv::text(e.member("id")) == t.plugin.id
                && (version == t.plugin.version || version == t.to)
            {
                continue;
            }
            if !entries.is_empty() {
                entries.push(',');
            }
            write_with(&mut entries, e, &BTreeMap::new());
        }
        for e in &t.lock {
            if !entries.is_empty() {
                entries.push(',');
            }
            entries.push_str(e);
        }
        if let Some(lock_val) = lock {
            with.insert((lock_val as *const Value) as usize, format!("{{\"plugins\":[{entries}]}}"));
        }
        let mut rewritten = String::new();
        write_with(&mut rewritten, &doc, &with);
        if let Some(dependencies) = doc.member("dependencies").filter(|_| choices_dropped) {
            // dependencies.items holds the nodes' itemChoices (RFC 0052): written again from what the move kept.
            let moved = crate::json::parse(rewritten.as_bytes()).ok_or("the moved document does not read back")?;
            with.insert((dependencies as *const Value) as usize, super::performance::document_dependencies_json(&moved)?);
            rewritten.clear();
            write_with(&mut rewritten, &doc, &with);
        }
        rewritten.push('\n');
        out.wrote = finish_copy(copy, ty, &rewritten, &t.types)?;
        out.copy = copy.to_path_buf();
        out.item.status = "moved".into();
        Ok(())
    })();
    if let Err(err) = work {
        out.item.status = "refused".into();
        out.item.reason = err;
        out.item.changes.clear();
        out.item.models.clear();
        if t.do_move {
            fv::remove_all(copy);
        }
        out.copy.clear();
    }
    Ok(Some(out))
}

/// The moved item's document into its staged copy, as its next revision (the answer), and the whole copy onto the drive: the
/// swap journals its renames, not what they name.
fn finish_copy(copy: &Path, ty: &ItemType, document: &str, types: &[ItemType]) -> Result<String, String> {
    let file = copy.join(&ty.document);
    write_atomically(&file, document)?;
    let mut info = read_info_file(&file, &ty.format, types)?;
    info.parent = info.revision;
    info.revision = random_id();
    info.hash = content_hash_file(&file)?;
    write_info(&file, &info)?;
    fv::sync_tree(copy);
    Ok(info.revision)
}

fn find_item_mut<'a>(items: &'a mut [VersionItem], id: &str) -> Option<&'a mut VersionItem> {
    items.iter_mut().find(|i| i.id == id)
}

/// The plugin a node plays and its version; None for a stand-in or a failed one, which play nothing.
fn played(host: &Host) -> Option<PluginVersion> {
    host.failure().is_empty().then(|| {
        host.descriptor(|d| PluginVersion {
            format: if Path::new(&*d.path.to_string_lossy()).extension().is_some_and(|e| e == "lv2") { "lv2" } else { "clap" }.to_owned(),
            id: d.id.to_string_lossy().into_owned(),
            version: d.version.to_string_lossy().into_owned(),
        })
    })
}

/// A plugin the open Performance plays at two or more versions at once (`SessionStatus::MixedVersions`), the versions in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixedVersions {
    pub format: String,
    pub id: String,
    pub name: String,
    pub versions: Vec<String>,
    /// The newest version claims to open the oldest's state (RFC 0043).
    pub claimed: bool,
    pub sound_changes: String,
}

impl Session {
    /// Audio port IDs wired to (`inputs`) or from (`outputs`) `node` in the open Performance.
    fn wired_audio_ports(&self, node: u32) -> (BTreeSet<u32>, BTreeSet<u32>) {
        let (mut inputs, mut outputs) = (BTreeSet::new(), BTreeSet::new());
        for w in &self.wires {
            if w.kind != super::WireKind::Audio {
                continue;
            }
            if w.to == node {
                inputs.insert(w.to_port);
            }
            if w.from == node {
                outputs.insert(w.from_port);
            }
        }
        for s in &self.scenes.list {
            for r in s.off_wires.iter().chain(s.wires.iter().map(|m| &m.wire)) {
                if r.kind != super::WireKind::Audio {
                    continue;
                }
                if r.to == node {
                    inputs.insert(r.to_port);
                }
                if r.from == node {
                    outputs.insert(r.from_port);
                }
            }
        }
        (inputs, outputs)
    }

    /// `Session::sessionStatus`'s mixedVersions (RFC 0043): the versions compared as `older` does, so 1 and 1.0 are one.
    pub(super) fn mixed_versions(&self) -> Vec<MixedVersions> {
        use super::packages_read::{store_folder, stored_identity};
        let mut plugins: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for p in self.nodes.keys().filter_map(|&n| played(&self.graph.node(n)?.host)) {
            let versions = plugins.entry((p.format, p.id)).or_default();
            let at = versions.partition_point(|v| older(v, &p.version));
            if versions.get(at).is_none_or(|v| older(&p.version, v)) {
                versions.insert(at, p.version);
            }
        }
        plugins
            .into_iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|((format, id), versions)| {
                let name = versions.last().and_then(|v| store_folder(&format, &id, v).ok()).map(|f| stored_identity(&f).name).filter(|n| !n.is_empty()).unwrap_or_else(|| id.clone());
                let oldest = PluginVersion { format: format.clone(), id: id.clone(), version: versions.first().cloned().unwrap_or_default() };
                let newest = versions.last().cloned().unwrap_or_default();
                let (claimed, sound_changes) = self.version_claim(&oldest, &newest).ok().flatten().map_or((false, String::new()), |c| (true, c.sound_changes));
                MixedVersions { format, id, name, versions, claimed, sound_changes }
            })
            .collect()
    }

    /// `Session::useVersion`: move the open Performance's nodes to a newer installed plugin version.
    pub fn use_version(
        &mut self,
        plugin: PluginVersion,
        to: String,
        asked: Vec<u32>,
        without_claim: bool,
    ) -> Result<VersionUsed, VersionError> {
        if self.staged {
            return Err(VersionError::Invalid("Finish pending graph edits before moving plugins to another version".into()));
        }
        if !older(&plugin.version, &to) {
            return Err(VersionError::Invalid(format!(
                "only a newer version than {} can be used; going back is undoing the edit",
                plugin.version
            )));
        }
        let builds = stored_builds(&plugin.format, &plugin.id, &to).map_err(VersionError::Failed)?;
        let build = builds.get(&platform()).cloned().ok_or_else(|| {
            VersionError::Invalid(format!("{} {to} is not installed here", plugin.id))
        })?;
        if !without_claim && self.version_claim(&plugin, &to).map_err(VersionError::Failed)?.is_none() {
            return Err(VersionError::Invalid(format!(
                "{} {to} does not say it opens sounds saved with {}: use it without the claim",
                plugin.id, plugin.version
            )));
        }
        // A node silent as the version is not here moves too (#893), its saved state opened by the newer one.
        let absent: BTreeSet<u32> = self.absent_plugins().into_iter().filter(|(_, p)| *p == plugin).map(|(node, _)| node).collect();
        let playing = |node: u32| {
            absent.contains(&node) || self.graph.node(node).is_some_and(|n| played(&n.host).as_ref() == Some(&plugin))
        };
        let mut nodes = Vec::new();
        for &node in &asked {
            if !self.nodes.contains_key(&node) {
                return Err(VersionError::Invalid("Unknown node".into()));
            }
            if !playing(node) {
                let name = self.nodes.get(&node).cloned().unwrap_or_default();
                return Err(VersionError::Invalid(format!("{name} does not play {} {}", plugin.id, plugin.version)));
            }
            nodes.push(node);
        }
        if asked.is_empty() {
            nodes.extend(self.nodes.keys().copied().filter(|&node| playing(node)));
        }
        if nodes.is_empty() {
            return Err(VersionError::Invalid(format!("the open Performance does not play {} {}", plugin.id, plugin.version)));
        }
        let worker = isolated_worker(&self.versions.worker);
        if worker.is_empty() {
            return Err(VersionError::Failed("no plugin worker program was found to open plugins in, apart from the engine".into()));
        }
        let mut policy = self.placement_policy();
        policy.worker = worker;
        let (rate, frames, plugin_id) = (self.rate, self.frames, plugin.id.clone());
        let assets = self.graph.assets();
        let open = |path: &str| -> Result<oscairn_engine_core::graph::Host, VersionError> {
            let worker = oscairn_engine_core::load_in_worker(&policy, path, &plugin_id, rate, frames, true, 0, assets)
                .map_err(|f| VersionError::Failed(f.message))?;
            let host = oscairn_engine_core::graph::Host::wrap(
                oscairn_engine_core::plugin::Plugin::Worker(Box::new(worker)),
                rate,
                frames,
            );
            host.set_assets(assets);
            Ok(host)
        };
        let values = |host: &oscairn_engine_core::graph::Host| {
            host.parameters(|parameters| {
                parameters
                    .iter()
                    .map(|p| (p.id, (p.name.to_string_lossy().into_owned(), host.parameter_value(p.id))))
                    .collect::<BTreeMap<_, _>>()
            })
        };
        let temp = VersionTemp::new()?;
        let mut changes = Vec::new();
        for &node in &nodes {
            let hosted = self.graph.node(node).ok_or_else(|| VersionError::Invalid("Unknown node".into()))?;
            let host = hosted.host.clone();
            let name = self.nodes.get(&node).cloned().unwrap_or_default();
            let directory = temp.0.join(node.to_string());
            host.save_snapshot(&directory.to_string_lossy()).map_err(|f| VersionError::Failed(f.message))?;
            let fresh = open(&build.to_string_lossy())?;
            let old_inputs = host.ports(true, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
            let old_outputs = host.ports(false, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
            let new_inputs = fresh.ports(true, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
            let new_outputs = fresh.ports(false, |ports| ports.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
            let (wired_inputs, wired_outputs) = self.wired_audio_ports(node);
            if !compatible_ports(&old_inputs, &new_inputs, &wired_inputs)
                || !compatible_ports(&old_outputs, &new_outputs, &wired_outputs)
                || fresh.note_input_ports() < host.note_input_ports()
                || fresh.note_output_ports() < host.note_output_ports()
            {
                return Err(VersionError::Failed(format!("{name}: its audio or note ports are not the same in {to}")));
            }
            fresh.load_snapshot(&directory.to_string_lossy()).map_err(|f| {
                VersionError::Failed(format!("{name}: its state does not open in {to} ({})", f.message))
            })?;
            if absent.contains(&node) {
                continue; // no build of the old version to read its parameters with, so no differences to list
            }
            let old_path = host.descriptor(|d| d.path.to_string_lossy().into_owned());
            let now = open(&old_path)?;
            now.load_snapshot(&directory.to_string_lossy()).map_err(|f| VersionError::Failed(f.message))?;
            let before = values(&now);
            let after = values(&fresh);
            for (id, (parameter, before_value)) in &before {
                match after.get(id) {
                    None => changes.push(VersionChange {
                        node: name.clone(),
                        name: parameter.clone(),
                        param: *id,
                        before: Some(*before_value),
                        after: None,
                    }),
                    Some((_, after_value)) if (after_value - before_value).abs() > 1e-9 => changes.push(VersionChange {
                        node: name.clone(),
                        name: parameter.clone(),
                        param: *id,
                        before: Some(*before_value),
                        after: Some(*after_value),
                    }),
                    _ => {}
                }
            }
            for (id, (parameter, after_value)) in &after {
                if !before.contains_key(id) {
                    changes.push(VersionChange {
                        node: name.clone(),
                        name: parameter.clone(),
                        param: *id,
                        before: None,
                        after: Some(*after_value),
                    });
                }
            }
        }
        self.record();
        let before_model = Arc::new(self.model());
        let replaced = (|| -> Result<(), VersionError> {
            for &node in &nodes {
                self.replace(node, &build.to_string_lossy(), &plugin.id, "").map_err(|e| match e {
                    super::ReplaceError::Invalid(m) => VersionError::Invalid(m),
                    super::ReplaceError::Failed(m) => VersionError::Failed(m),
                })?;
                let host = self.graph.node(node).ok_or_else(|| VersionError::Failed("Unknown node".into()))?.host.clone();
                host.load_snapshot(&temp.0.join(node.to_string()).to_string_lossy())
                    .map_err(|f| VersionError::Failed(f.message))?;
            }
            Ok(())
        })();
        if let Err(error) = replaced {
            let now = self.model();
            let _ = self.apply(&now, before_model.as_ref());
            return Err(error);
        }
        self.record();
        Ok(VersionUsed { revision: self.revision, changes })
    }
    /// Set the plugin worker program path used by `versions.plan` / `versions.move` (mirrors `placementPolicy().worker`).
    pub fn set_version_worker(&mut self, worker: impl Into<String>) {
        self.versions.worker = worker.into();
    }

    /// Whether a version plan or move job is currently running (`Session::versionJobRunning`).
    pub fn version_job_running(&mut self) -> bool {
        let Some(id) = self.versions.work.as_ref().map(|w| w.0.id) else { return false };
        self.version_job(id).is_ok_and(|j| j.state == "running")
    }

    /// Settle any move or undo journals left unfinished under `Moves/` at startup (`Session::recoverVersionMoves`).
    pub fn recover_version_moves(&mut self) {
        let Ok(folder) = fv::moves_folder() else { return };
        if !folder.is_dir() {
            return;
        }
        let Ok(lock) = MovesLock::new() else { return };
        if !lock.held() {
            return;
        }
        let mut changed = false;
        let Ok(entries) = std::fs::read_dir(&folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !path.is_dir() || name.starts_with('.') {
                continue;
            }
            if !fv::exists(&path.join("move.json")) {
                remove_move_dir(&path);
                continue;
            }
            if let Ok(mut j) = read_journal(&name) {
                if j.state == "preparing" || j.state == "swapping" {
                    let _ = settle_swap(&mut j);
                    changed = true;
                } else if !j.undoing.is_empty() {
                    let _ = settle_undo(&mut j);
                    changed = true;
                }
            }
        }
        drop(lock);
        if changed {
            if let Ok(l) = self.library() {
                l.rescan();
            }
        }
    }

    /// Plan moving library items from `plugin` to `to` (`Session::planVersionMove`).
    pub fn plan_version_move(&mut self, plugin: PluginVersion, to: String, scope: VersionScope) -> Result<u64, VersionError> {
        let mut ids: BTreeSet<String> = scope.items.into_iter().collect();
        if !scope.setlist.is_empty() {
            let s = self.setlist(&scope.setlist).map_err(VersionError::Failed)?;
            ids.extend(setlist_performances(&s));
        }
        if ids.is_empty() && scope.library.is_empty() && !scope.all {
            return Err(VersionError::Invalid("which items: items, library, setlist or all".into()));
        }
        let l = self.library().map_err(VersionError::Failed)?;
        let mut unknown = Vec::new();
        for id in &ids {
            if l.find(id).is_none() {
                unknown.push(id.clone());
            }
        }
        let mut items = Vec::new();
        for i in l.items() {
            if scope.all || ids.contains(&i.id) || (!scope.library.is_empty() && (i.origin.library == scope.library || i.library == scope.library)) {
                items.push(i.clone());
            }
        }
        self.start_version_job(plugin, to, items, unknown, false, false)
    }

    /// Move library items from `plugin` to `to` (`Session::moveVersions`).
    pub fn move_versions(&mut self, plugin: PluginVersion, to: String, items: Vec<String>, without_claim: bool) -> Result<u64, VersionError> {
        if let Ok(level) = std::env::var("OSCAIRN_RELIABILITY") {
            if (level == "instrument" || level == "pass-through") && self.shared.playing.load(Ordering::SeqCst) {
                return Err(VersionError::Failed("Stop the transport to move sounds".into()));
            }
        }
        if items.is_empty() {
            return Err(VersionError::Invalid("which items to move".into()));
        }
        let unique: BTreeSet<String> = items.into_iter().collect();
        let l = self.library().map_err(VersionError::Failed)?;
        let mut found = Vec::new();
        let mut unknown = Vec::new();
        for id in unique {
            if let Some(i) = l.find(&id) {
                found.push(i.clone());
            } else {
                unknown.push(id);
            }
        }
        self.start_version_job(plugin, to, found, unknown, true, without_claim)
    }

    fn start_version_job(
        &mut self,
        plugin: PluginVersion,
        to: String,
        mut items: Vec<LibraryItem>,
        unknown: Vec<String>,
        do_move: bool,
        without_claim: bool,
    ) -> Result<u64, VersionError> {
        if self.version_job_running() {
            return Err(VersionError::Busy("a version job is running; wait for it to finish".into()));
        }
        if (plugin.format != "clap" && plugin.format != "lv2") || plugin.id.is_empty() || plugin.version.is_empty() || to.is_empty() {
            return Err(VersionError::Invalid("name the plugin by format, ID and version, and the version to move to".into()));
        }
        if !older(&plugin.version, &to) {
            return Err(VersionError::Invalid(format!(
                "only a newer version than {} can be moved to; going back is undoing the move",
                plugin.version
            )));
        }
        if items.len() + unknown.len() > MOST_ITEMS {
            return Err(VersionError::Invalid(format!("at most {MOST_ITEMS} items at once")));
        }
        let worker = isolated_worker(&self.versions.worker);
        if worker.is_empty() {
            return Err(VersionError::Failed("no plugin worker program was found to open plugins in, apart from the engine".into()));
        }
        let builds = stored_builds(&plugin.format, &plugin.id, &to).map_err(VersionError::Failed)?;
        let this_platform = platform();
        let Some(build) = builds.get(&this_platform).cloned() else {
            return Err(VersionError::Invalid(format!("{} {to} is not installed here", plugin.id)));
        };
        let mut lock = Vec::new();
        for (for_platform, b) in &builds {
            let digest = bundle_digest(b).map_err(|e| VersionError::Failed(e.to_string()))?;
            lock.push(format!(
                "{{\"format\":{},\"id\":{},\"version\":{},\"platform\":{},\"sha256\":{}}}",
                quote(&plugin.format),
                quote(&plugin.id),
                quote(&to),
                quote(for_platform),
                quote(&digest)
            ));
        }
        let old_builds = stored_builds(&plugin.format, &plugin.id, &plugin.version).map_err(VersionError::Failed)?;
        let old = old_builds.get(&this_platform).cloned();
        let claim = self.version_claim(&plugin, &to).map_err(VersionError::Failed)?;
        let claimed = claim.is_some() || (do_move && without_claim);
        if do_move && claim.is_none() && (items.len() + unknown.len() != 1 || !without_claim) {
            return Err(VersionError::Invalid(format!(
                "{} {to} does not say it opens sounds saved with {}: move one item at a time, without the claim",
                plugin.id, plugin.version
            )));
        }
        let home = data_home().map_err(VersionError::Failed)?;
        let types = self.library().map_err(VersionError::Failed)?.types.clone();
        let stage = if do_move {
            remove_stale_staging(&home);
            let s = staging_folder("move").map_err(VersionError::Failed)?;
            std::fs::create_dir_all(&s).map_err(|e| VersionError::Failed(format!("cannot create {}: {e}", s.display())))?;
            s
        } else {
            PathBuf::new()
        };

        self.versions.jobs += 1;
        let id = self.versions.jobs;
        let mut job = VersionJob { id, state: "running".into(), claim, ..VersionJob::default() };
        for u in unknown {
            job.items.push(VersionItem { id: u, status: "refused".into(), reason: "not in the library".into(), ..VersionItem::default() });
        }
        let open_id = self.performance.info.id.clone();
        items.retain(|i| {
            if open_id.is_empty() || i.id != open_id || !i.library.is_empty() {
                return true;
            }
            job.items.push(VersionItem {
                id: i.id.clone(),
                name: i.name.clone(),
                kind: i.kind.clone(),
                status: "refused".into(),
                reason: "it is the open Performance: move its parts with parts.useVersion and save it, or open another first".into(),
                ..VersionItem::default()
            });
            false
        });
        job.total = items.len() as u32;

        let watch = Arc::new(Watch::default());
        let work = Arc::new(VersionWork {
            id,
            shared: Mutex::new(JobShared { job, checked: Vec::new(), finished: false }),
            swapped: AtomicBool::new(false),
            stage,
            target: Target {
                plugin,
                to,
                build,
                old,
                lock,
                claimed,
                do_move,
                worker,
                types,
                home,
                rate: self.rate,
                frames: self.frames,
                assets: crate::sys::Assets(self.graph.assets()),
                item_listing: Some(self.item_listing),
            },
            watch: watch.clone(),
            thread: Mutex::new(None),
        });

        self.versions.work = None; // the last job's thread is done; joined here
        let worker_ref = work.clone();
        let handle = std::thread::spawn(move || {
            for (n, item) in items.into_iter().enumerate() {
                if watch.cancel.load(Ordering::SeqCst) {
                    break;
                }
                let copy = worker_ref.stage.join(n.to_string());
                let checked = match check_item(&item, &worker_ref.target, &copy, &watch) {
                    Ok(c) => c,
                    Err(err) => Some(Checked {
                        item: VersionItem {
                            id: item.id,
                            name: item.name,
                            kind: item.kind,
                            status: "refused".into(),
                            reason: err,
                            ..VersionItem::default()
                        },
                        copy: PathBuf::new(),
                        was: String::new(),
                        wrote: String::new(),
                        path: PathBuf::new(),
                        inside: String::new(),
                    }),
                };
                let mut guard = lock_unpoisoned(&worker_ref.shared);
                guard.job.checked += 1;
                if let Some(c) = checked {
                    guard.job.items.push(c.item.clone());
                    if !c.copy.as_os_str().is_empty() {
                        guard.checked.push(c);
                    }
                }
            }
            lock_unpoisoned(&worker_ref.shared).finished = true;
        });
        *lock_unpoisoned(&work.thread) = Some(handle);
        self.versions.work = Some(OwnWork(work));
        Ok(id)
    }

    /// Poll a version plan or move job; commits swaps once the worker finishes (`Session::versionJob`).
    pub fn version_job(&mut self, id: u64) -> Result<VersionJob, VersionError> {
        let Some(work) = self.versions.work.as_ref().filter(|w| w.0.id == id).map(|w| w.0.clone()) else {
            return Err(VersionError::Invalid(format!("no version job {id}")));
        };
        {
            let guard = lock_unpoisoned(&work.shared);
            if !guard.finished || work.swapped.load(Ordering::SeqCst) {
                return Ok(guard.job.clone());
            }
        }
        if let Some(handle) = lock_unpoisoned(&work.thread).take() {
            let _ = handle.join();
        }
        work.swapped.store(true, Ordering::SeqCst);

        let mut error = lock_unpoisoned(&work.shared).job.error.clone();
        let checked = std::mem::take(&mut lock_unpoisoned(&work.shared).checked);
        let mut journal = Journal::default();

        let swap_result: Result<(), String> = (|| {
            let mut ready: Vec<&Checked> = Vec::new();
            {
                let l = self.library()?;
                let mut guard = lock_unpoisoned(&work.shared);
                for c in &checked {
                    let unchanged = l.find(&c.item.id).is_some_and(|now| now.revision == c.was && Path::new(&now.path) == c.path);
                    if !unchanged {
                        if let Some(r) = find_item_mut(&mut guard.job.items, &c.item.id) {
                            r.status = "savedSince".into();
                            r.changes.clear();
                            r.models.clear();
                        }
                    } else {
                        ready.push(c);
                    }
                }
            }
            if !ready.is_empty() {
                let moving = MovesLock::new()?;
                moving.require()?;
                let now_date = utc_date();
                let suffix = random_id();
                let date_part = now_date.get(..10).unwrap_or(&now_date);
                let hex_part = suffix.get(..8).unwrap_or(&suffix);
                journal.move_id = format!("{date_part}-{hex_part}");
                journal.date = now_date;
                journal.state = "preparing".into();
                journal.plugin = work.target.plugin.clone();
                journal.to = work.target.to.clone();
                let dir = fv::moves_folder()?.join(&journal.move_id);
                std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
                for c in &ready {
                    journal.items.push(JournalItem {
                        id: c.item.id.clone(),
                        kind: c.item.kind.clone(),
                        revision: c.wrote.clone(),
                        path: c.inside.clone(),
                    });
                }
                write_journal(&journal)?;
                for c in &ready {
                    let staged = dir.join(format!("{}.new", c.item.id));
                    std::fs::rename(&c.copy, &staged).map_err(|e| fv::rename_error(&c.copy, &staged, &e))?;
                    fv::sync_path(&dir);
                    fv::crash_point();
                }
                journal.state = "swapping".into();
                write_journal(&journal)?;
                for c in &ready {
                    fv::rename_durably(&c.path, &dir.join(&c.item.id))?;
                    fv::rename_durably(&dir.join(format!("{}.new", c.item.id)), &c.path)?;
                }
                journal.state = "done".into();
                write_journal(&journal)?;
            }
            Ok(())
        })();

        if let Err(e) = swap_result {
            error = e;
            let settle: Result<(), String> = (|| {
                let settling = MovesLock::new()?;
                settling.require()?;
                if !journal.move_id.is_empty() && fv::exists(&fv::journal_of(&journal.move_id)?) {
                    let mut now = read_journal(&journal.move_id)?;
                    settle_swap(&mut now)?;
                    journal = now;
                } else {
                    if !journal.move_id.is_empty() {
                        remove_move_dir(&fv::moves_folder()?.join(&journal.move_id));
                    }
                    journal = Journal::default();
                }
                Ok(())
            })();
            if let Err(x) = settle {
                error.push_str("; and settling it failed (the next start settles it): ");
                error.push_str(&x);
            }
        }

        let moved: BTreeSet<String> = journal.items.iter().map(|i| i.id.clone()).collect();
        {
            let mut guard = lock_unpoisoned(&work.shared);
            for c in &checked {
                if let Some(r) = find_item_mut(&mut guard.job.items, &c.item.id) {
                    if r.status == "moved" && !moved.contains(&c.item.id) {
                        r.status = "refused".into();
                        r.reason = if error.is_empty() { "it was not put in place".into() } else { format!("it could not be put in place: {error}") };
                        r.changes.clear();
                        r.models.clear();
                    }
                }
            }
        }
        if !journal.items.is_empty() {
            match self.library() {
                Ok(l) => {
                    l.rescan();
                }
                Err(e) if error.is_empty() => error = e,
                Err(_) => {}
            }
        }
        if !work.stage.as_os_str().is_empty() {
            fv::remove_all(&work.stage);
        }
        let prune = self.versions.prune.take_if(|(job, _)| *job == id).filter(|_| error.is_empty());
        let pruned = prune.map(|(_, plugin)| self.prune_version(&plugin));
        let mut guard = lock_unpoisoned(&work.shared);
        guard.job.pruned = pruned;
        guard.job.move_id = if journal.items.is_empty() { String::new() } else { journal.move_id };
        guard.job.state = if error.is_empty() { "done".into() } else { "failed".into() };
        guard.job.error = error;
        Ok(guard.job.clone())
    }

    /// List kept moves, newest first (`Session::versionMoves`).
    pub fn version_moves(&mut self) -> Vec<VersionMove> {
        let mut out = Vec::new();
        let Ok(folder) = fv::moves_folder() else { return out };
        let Ok(entries) = std::fs::read_dir(&folder) else { return out };
        let Ok(l) = self.library() else { return out };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(m) = read_journal(&name) {
                let mut v = VersionMove {
                    move_id: m.move_id,
                    date: m.date,
                    plugin: m.plugin,
                    to: m.to,
                    items: Vec::with_capacity(m.items.len()),
                    undoable: false,
                };
                for i in &m.items {
                    if l.find(&i.id).is_some_and(|now| now.revision == i.revision) {
                        v.undoable = true;
                    }
                    v.items.push(i.id.clone());
                }
                out.push(v);
            }
        }
        out.sort_by(|a, b| b.date.cmp(&a.date));
        out
    }

    /// Undo a kept move for every item not saved since (`Session::undoVersionMove`).
    pub fn undo_version_move(&mut self, move_id: &str) -> Result<Vec<VersionUndone>, VersionError> {
        if self.version_job_running() {
            return Err(VersionError::Busy("a version job is running; wait for it to finish".into()));
        }
        let mut out = Vec::new();
        {
            let lock = MovesLock::new().map_err(VersionError::Failed)?;
            lock.require().map_err(VersionError::Failed)?;
            let mut j = read_journal(move_id).map_err(|e| map_journal_err(move_id, e))?;
            if j.state != "done" || !j.undoing.is_empty() {
                return Err(VersionError::Failed(format!("the move {move_id} is not settled")));
            }
            let moves_dir = fv::moves_folder().map_err(VersionError::Failed)?;
            {
                let l = self.library().map_err(VersionError::Failed)?;
                for i in &j.items {
                    if l.find(&i.id)
                        .is_some_and(|now| now.revision == i.revision && inside_data(Path::new(&now.path)) == i.path && moves_dir.join(move_id).join(&i.id).is_dir())
                    {
                        j.undoing.push(i.id.clone());
                    }
                }
            }
            write_journal(&j).map_err(VersionError::Failed)?;
            let items = j.items.clone();
            let undo_result: Result<(), String> = (|| {
                for id in &j.undoing {
                    let Some(i) = j.items.iter().find(|x| &x.id == id) else { continue };
                    let target = fv::place(&i.path)?;
                    fv::rename_durably(&target, &moves_dir.join(move_id).join(format!(".{id}.undone")))?;
                    fv::rename_durably(&moves_dir.join(move_id).join(id), &target)?;
                }
                Ok(())
            })();
            if let Err(err) = undo_result {
                let _ = settle_undo(&mut j);
                if let Ok(l) = self.library() {
                    l.rescan();
                }
                return Err(VersionError::Failed(err));
            }
            let undone = settle_undo(&mut j).map_err(VersionError::Failed)?;
            for i in &items {
                out.push(VersionUndone { id: i.id.clone(), saved_since: !undone.contains(&i.id) });
            }
        }
        if let Ok(l) = self.library() {
            l.rescan();
        }
        Ok(out)
    }

    /// Forget a kept move and remove its kept folders (`Session::forgetVersionMove`).
    pub fn forget_version_move(&mut self, move_id: &str) -> Result<(), VersionError> {
        let lock = MovesLock::new().map_err(VersionError::Failed)?;
        lock.require().map_err(VersionError::Failed)?;
        let j = read_journal(move_id).map_err(|e| map_journal_err(move_id, e))?;
        if j.state != "done" || !j.undoing.is_empty() {
            return Err(VersionError::Failed(format!("the move {move_id} is not settled (an undo was cut short); start again to settle it")));
        }
        let dir = fv::moves_folder().map_err(VersionError::Failed)?.join(move_id);
        for i in &j.items {
            fv::remove_all(&dir.join(&i.id));
        }
        remove_move_dir(&dir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempHome {
        path: PathBuf,
    }

    impl TempHome {
        fn new() -> Result<Self, String> {
            let path = std::env::temp_dir().join(format!("oscairn-version-guard-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            crate::files::TEST_DATA_HOME.set(Some(path.clone()));
            Ok(Self { path })
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            crate::files::TEST_DATA_HOME.set(None);
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn running_job(session: &mut Session) {
        let work = Arc::new(VersionWork {
            id: 1,
            shared: Mutex::new(JobShared {
                job: VersionJob { id: 1, state: "running".into(), ..VersionJob::default() },
                checked: Vec::new(),
                finished: false,
            }),
            swapped: AtomicBool::new(false),
            target: Target {
                plugin: PluginVersion::default(),
                to: String::new(),
                build: PathBuf::new(),
                old: None,
                lock: Vec::new(),
                claimed: false,
                do_move: false,
                worker: String::new(),
                types: Vec::new(),
                home: PathBuf::new(),
                rate: 48_000.0,
                frames: 512,
                assets: crate::sys::Assets(None),
                item_listing: None,
            },
            stage: PathBuf::new(),
            watch: Arc::default(),
            thread: Mutex::new(None),
        });
        session.versions.work = Some(OwnWork(work));
    }

    #[test]
    fn whole_matches_the_cpp_strtoul_prefix() {
        let number = |text: &str| whole(Some(&Value::Number(text.to_owned())));
        assert_eq!(number("0"), 0);
        assert_eq!(number("1"), 1);
        assert_eq!(number("4294967295"), u32::MAX);
        assert_eq!(number("4294967296"), 0);
        assert_eq!(number("4294967301"), 5);
        assert_eq!(number("1.5"), 1);
        assert_eq!(number("-1"), u32::MAX);
        assert_eq!(number("18446744073709551616"), u32::MAX);
        assert_eq!(whole(None), 0);
    }

    // A move swaps its staged copy in by renames, which survive a power cut: what they name must too (#862).
    #[test]
    fn a_moved_copy_is_on_the_drive_before_the_swap() -> Result<(), String> {
        let types = item_types::built_in();
        let ty = item_types::item_type(&types, "performance").ok_or("the Performance type")?;
        let home = std::env::temp_dir().join(format!("oscairn-staged-copy-{}", std::process::id()));
        let copy = home.join("staged");
        let state = copy.join("nodes/node-1/state.clap");
        std::fs::create_dir_all(copy.join("nodes/node-1")).and_then(|()| std::fs::write(&state, b"state")).map_err(|e| e.to_string())?;
        let document = format!(r#"{{"format":"{}","version":{},"info":{{"id":"a","name":"A","description":"","tags":[],"color":"","revision":"r1","parent":"","hash":"","origin":null}},"dependencies":{{"items":[]}},"nodes":[]}}"#, ty.format, ty.version);
        let revision = finish_copy(&copy, ty, &document, &types)?;
        let info = read_info_file(&copy.join(&ty.document), &ty.format, &types)?;
        assert_eq!((info.parent.as_str(), &info.revision), ("r1", &revision));
        assert!(fv::flushed(&copy).contains(&state));
        fv::remove_all(&home);
        Ok(())
    }

    // An install cut off at any moment leaves the old or the new (#862): one that cannot take the old one's place leaves it
    // as it was, and what a cut left aside is put back at the next start unless the new one is in its place.
    #[test]
    fn a_cut_install_leaves_the_old_or_the_new() -> Result<(), String> {
        let home = std::env::temp_dir().join(format!("oscairn-cut-install-{}", std::process::id()));
        fv::remove_all(&home);
        let put = |at: &str, what: &str| std::fs::create_dir_all(home.join(at)).and_then(|()| std::fs::write(home.join(at).join("file"), what)).map_err(|e| e.to_string());
        let holds = |at: &str| std::fs::read_to_string(home.join(at).join("file")).ok();
        let (old, new) = (Some("old".to_owned()), Some("new".to_owned()));

        put("Plugins/clap/p@1/linux", "old")?;
        let target = home.join("Plugins/clap/p@1/linux");
        assert!(fv::install_folder(&home.join("missing"), &target).is_err());
        assert_eq!(holds("Plugins/clap/p@1/linux"), old);
        put("Plugins/clap/p@1/.linux.partial", "new")?;
        fv::install_folder(&home.join("Plugins/clap/p@1/.linux.partial"), &target)?;
        assert_eq!((holds("Plugins/clap/p@1/linux"), holds("Plugins/clap/p@1/.linux.old")), (new.clone(), None));

        // Cut with the old one aside: before the new one has its place, and after.
        put("Plugins/lv2/p@1/.linux.old", "old")?;
        put("Plugins/clap/p@1/.linux.old", "old")?;
        put("AssetLibraries/a/.1.0.old", "old")?;
        put("AssetLibraries/a/.1.1.partial", "new")?;
        put("AssetLibraries/b/.1.0.old", "old")?;
        put("AssetLibraries/b/1.1", "new")?;
        crate::files::TEST_DATA_HOME.set(Some(home.clone()));
        let started = Session::new(48_000.0, 512).map(drop);
        crate::files::TEST_DATA_HOME.set(None);
        started?;
        assert_eq!((holds("Plugins/lv2/p@1/linux"), holds("Plugins/clap/p@1/linux")), (old.clone(), new.clone()));
        assert_eq!((holds("AssetLibraries/a/1.0"), holds("AssetLibraries/b/1.0"), holds("AssetLibraries/b/1.1")), (old, None, new));
        for gone in ["Plugins/clap/p@1/.linux.old", "AssetLibraries/a/.1.0.old", "AssetLibraries/b/.1.0.old"] {
            assert!(!home.join(gone).exists(), "{gone}");
        }
        fv::remove_all(&home);
        Ok(())
    }

    #[test]
    fn remove_unused_refuses_a_running_version_job() -> Result<(), String> {
        let _home = TempHome::new()?;
        let mut session = Session::new(48_000.0, 512)?;
        running_job(&mut session);
        let plugin = PluginVersion { format: "clap".into(), id: "org.test.missing".into(), version: "1".into() };
        let err = session.remove_unused_plugins(&[plugin]).err().unwrap_or_default();
        assert!(err.contains("a version job is running; wait for it to finish"), "{err}");
        Ok(())
    }

    #[test]
    fn compatible_ports_allows_dropping_unwired_non_main_and_adding_optional() {
        let main_only = vec![(0, 2, CLAP_AUDIO_PORT_IS_MAIN)];
        let with_buses = vec![(0, 2, CLAP_AUDIO_PORT_IS_MAIN), (1, 2, 0), (2, 2, 0)];
        let none = BTreeSet::new();
        let wired_main = BTreeSet::from([0]);
        let wired_bus1 = BTreeSet::from([0, 1]);

        // Dropping unwired Bus 1..2 (draft-4 -> draft-5) succeeds.
        assert!(compatible_ports(&with_buses, &main_only, &none));
        assert!(compatible_ports(&with_buses, &main_only, &wired_main));
        // Dropping wired Bus 1 is refused.
        assert!(!compatible_ports(&with_buses, &main_only, &wired_bus1));
        // Adding optional ports (sidechain or aux outputs) succeeds.
        assert!(compatible_ports(&main_only, &with_buses, &wired_main));
        assert!(compatible_ports(&[], &[(0, 2, 0)], &none));
        // Changing main channel count, removing main, or losing IS_MAIN is refused.
        assert!(!compatible_ports(&[(0, 1, CLAP_AUDIO_PORT_IS_MAIN)], &[(0, 2, CLAP_AUDIO_PORT_IS_MAIN)], &none));
        assert!(!compatible_ports(&main_only, &[], &none));
        assert!(!compatible_ports(&main_only, &[(0, 2, 0)], &none));
        // Without IS_MAIN flag, index 0 is treated as main.
        assert!(compatible_ports(&[(0, 2, 0), (1, 2, 0)], &[(0, 2, 0)], &none));
        assert!(!compatible_ports(&[(0, 2, 0), (1, 2, 0)], &[(0, 1, 0)], &none));
        // Promoting a wired non-main port to IS_MAIN is refused.
        assert!(!compatible_ports(
            &[(0, 2, CLAP_AUDIO_PORT_IS_MAIN), (1, 2, 0)],
            &[(0, 2, CLAP_AUDIO_PORT_IS_MAIN), (1, 2, CLAP_AUDIO_PORT_IS_MAIN)],
            &wired_bus1,
        ));
        // Demoting an implicit main (index 0, no IS_MAIN) by prepending another port or flagging another port IS_MAIN is refused.
        assert!(!compatible_ports(&[(0, 2, 0)], &[(9, 2, 0), (0, 2, 0)], &none));
        assert!(!compatible_ports(&[(0, 2, 0)], &[(0, 2, 0), (9, 2, CLAP_AUDIO_PORT_IS_MAIN)], &none));
        // Explicitly flagging the implicit main port IS_MAIN preserves its main role.
        assert!(compatible_ports(&[(0, 2, 0)], &[(0, 2, CLAP_AUDIO_PORT_IS_MAIN)], &none));
    }

    #[test]
    fn wired_audio_ports_in_doc_collects_wires_and_scenes() -> Result<(), String> {
        let doc = fv::parse(
            br#"{"wires":[{"kind":"audio","from":"node-1","to":"output","fromPort":0,"toPort":0},{"kind":"notes","from":"input","to":"node-1","fromPort":0,"toPort":3}],"scenes":[{"wires":[{"kind":"audio","from":"node-1","to":"output","fromPort":2,"toPort":0}],"offWires":[{"kind":"audio","from":"input","to":"node-1","fromPort":0,"toPort":1}]}]}"#,
        )?;
        let (ins, outs) = wired_audio_ports_in_doc(&doc, "node-1");
        assert_eq!(ins, BTreeSet::from([1]));
        assert_eq!(outs, BTreeSet::from([0, 2]));
        assert_eq!(ports_json(&[(0, 2, 1)]), r#"[{"id":0,"channels":2,"flags":1}]"#);
        Ok(())
    }
}

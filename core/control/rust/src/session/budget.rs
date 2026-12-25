// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resource budgets, admission, measurements, apps memory and residents (RFC 0025, RFC 0045,
//! RFC 0049 step 4 section 4), ported from `core/control/src/budget.cpp`, `busiest_load.h`,
//! and the resident-memory helpers of `performance.cpp`.

use super::compat::Played;
use super::Session;
use oscairn_engine_core::context::SoundContext;
use crate::files::{self, repository::older};
use crate::json::{self, Value};
use oscairn_engine_core::graph::Graph;
use clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN;
use oscairn_package::rules::{platform, plugin_folder_name};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default guess for a plugin never measured here (budget.cpp's `unmeasuredCpu`, `workerFloor`).
const UNMEASURED_CPU: f64 = 0.02;
const WORKER_FLOOR: u64 = 8 << 20;
const MAX_RUNNING_APPS: usize = 64; // json_rpc.cpp:912 caps app arrays at 64; retained RPC app state uses the same bound.
const MAX_APP_NAME_BYTES: usize = 128; // hosts/common/rust/src/app_manifest.rs:55-57 caps an app ID at 128 bytes.

/// Measurement constants (budget.cpp).
const REST_BLOCKS: f64 = 4000.0;
const FALL_BLOCKS: f64 = 60000.0;
const QUIET_SECONDS: f64 = 0.5;
const LONG_TICK_SECONDS: f64 = 0.25;
const RESTART_SECONDS: f64 = 2.0;
const ENOUGH_SAMPLES: u32 = 100;
const SEED_SAMPLES: u32 = 4;
const WARMUP_BLOCKS: u64 = 32;
const CERTAIN_BLOCKS: u32 = 8000;
const MEASUREMENTS_VERSION: i64 = 6;
const MAX_MEASUREMENTS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STATE_DIGEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ESTIMATE_JSON_BYTES: u64 = 4096;
const MAX_MEMORY_VALUE: f64 = (1u64 << 40) as f64;

/// Resource budget (`Control::Budget`, control.h).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Budget {
    pub cpu: f64,
    pub memory: u64,
    pub device: u64,
    pub system: u64,
    pub floor: u64,
    pub margin: u64,
    pub available: u64,
    /// Most that apps' own reservations may hold in all (0: none set).
    pub app_cap: u64,
}

/// An app's memory reservation (`Control::AppMemory`, control.h).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppMemory {
    pub app: String,
    pub reserve: u64,
    pub reason: String,
    pub locked: bool,
    /// Monotonic counter of when it started or was last in front, for LRU eviction.
    pub used: u64,
}

/// Result of asking to launch an app (`Control::Launch`, renamed to avoid colliding with `scenes::Launch`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppLaunch {
    pub admitted: bool,
    pub offer_next: bool,
    pub reason: String,
}

/// An app the player had in front or that started (`Control::RecentApp`, control.h). `let_go`: a Performance switch let it go
/// from memory; it stays listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentApp {
    pub app: String,
    pub let_go: bool,
}

/// The memory classes now (`Control::MemoryState`, control.h).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryState {
    pub device: u64,
    pub reserved: u64,
    pub share: u64,
    pub floor: u64,
    pub margin: u64,
    pub committed: u64,
    pub opportunistic: u64,
    pub available: u64,
    pub system_available: u64,
    pub shell: u64,
    pub running: Vec<AppMemory>,
    pub always_available: Vec<AppMemory>,
    /// The most recent first, at most 32.
    pub recent: Vec<RecentApp>,
    pub next_prepared: bool,
    pub next_committed: bool,
}

/// Resident plugin instances released by `memory.release` (`Control::Released`, control.h).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Released {
    pub instances: u32,
    pub bytes: u64,
}

/// One plugin's estimated or measured cost (`Control::Cost`, control.h).
#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    pub name: String,
    pub plugin: String,
    pub cpu: f64,
    pub memory: u64,
    pub measured: bool,
    pub part: String,
    pub certain: bool,
    pub rest: f64,
    pub earlier: bool,
}

impl Default for Cost {
    fn default() -> Self {
        Self {
            name: String::new(),
            plugin: String::new(),
            cpu: 0.0,
            memory: 0,
            measured: false,
            part: String::new(),
            certain: true,
            rest: 0.0,
            earlier: false,
        }
    }
}

/// What a Performance needs against the budget (`Control::Estimate`, control.h).
#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub cpu: f64,
    pub memory: u64,
    pub plugins: Vec<Cost>,
    pub budget: Budget,
    pub fits: bool,
    pub seamless: bool,
    pub longest: f64,
    pub cores: u32,
    pub uncertain: bool,
    pub fades: bool,
}

impl Default for Estimate {
    fn default() -> Self {
        Self {
            cpu: 0.0,
            memory: 0,
            plugins: Vec::new(),
            budget: Budget::default(),
            fits: true,
            seamless: true,
            longest: 0.0,
            cores: 1,
            uncertain: false,
            fades: false,
        }
    }
}

/// Issue 330: what a switch short of memory or CPU gives up of the outgoing Performance (`Session::Steps`): nodes kept as they
/// are, and those let go so that the next fits beside the rest, the silent first, then the least missed of those sounding.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::session) struct Steps {
    pub kept: BTreeSet<u32>,
    pub released: BTreeSet<u32>,
    /// It rings out beside what is left (`released` may be empty: short of CPU alone, the silent stay).
    pub fits: bool,
    /// Short of memory, not of CPU alone.
    pub memory: bool,
    /// It fits, if at all, only by giving up sounding nodes, not the silent ones alone.
    pub sounding_cut: bool,
}

/// A Performance's estimate with its parts apart or on shared instances (`Session::Sharing`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::session) struct Sharing {
    pub estimate: Estimate,
    pub share: bool,
    pub notice: String,
    pub steps: Steps,
}

/// What an estimate and the library's list read of a saved Performance or Sound.
pub(in crate::session) struct SavedItem {
    folder: PathBuf,
    pub(in crate::session) doc: Value, // only the members named in SavedItem::READ
    digests: OnceLock<BTreeMap<String, String>>, // each node's state digest by key, read when first asked for
}
impl SavedItem {
    /// The members read of a document, at any depth: the rest (scenes, controls, sounds) is not kept, so a whole library's fit in memory.
    const READ: [&str; 24] = [
        "bus", "chain", "engine", "flags", "format", "from", "fromPort", "id", "input", "key", "kind", "lanes", "level", "maxNotes", "name", "nodes",
        "outputs", "parts", "pathHint", "plugin", "sends", "splits", "version", "wires",
    ];

    pub(in crate::session) fn read(directory: &str) -> Result<SavedItem, String> {
        let folder = PathBuf::from(directory);
        let file = folder.join(if folder.join("sound.json").exists() { "sound.json" } else { "performance.json" });
        // state_files::read's fs::file_size throws first for a missing file, as the C++ library words it.
        std::fs::metadata(&file).map_err(|e| oscairn_clap_host::state::std_fs_error("file_size", &e, &[&file]).message)?;
        let bytes = read_bounded(&file, MAX_DOCUMENT_BYTES).ok_or_else(|| format!("cannot read {}", file.display()))?;
        let mut doc = json::parse(&bytes).ok_or_else(|| format!("not a Performance or a Sound: {directory}"))?;
        if !matches!(doc.member("nodes"), Some(Value::Array(_))) {
            return Err(format!("not a Performance or a Sound: {directory}"));
        }
        Self::keep_read(&mut doc);
        Ok(SavedItem { folder, doc, digests: OnceLock::new() })
    }

    fn keep_read(value: &mut Value) {
        match value {
            Value::Object(members) => {
                members.retain(|(name, _)| name == "sound" || Self::READ.contains(&name.as_str()));
                for (name, v) in members {
                    match v {
                        Value::Object(inner) if name == "sound" => inner.clear(), // only whether it is null is read
                        _ => Self::keep_read(v),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(Self::keep_read),
            _ => {}
        }
    }

    fn digest(&self, key: &str) -> &str {
        let read = || nodes_of(&self.doc).iter().map(|n| json_str(n.member("key"))).map(|key| (key.to_owned(), state_digest(&self.folder.join("nodes").join(key)))).collect();
        self.digests.get_or_init(read).get(key).map_or("", String::as_str)
    }
}

fn nodes_of(doc: &Value) -> &[Value] {
    match doc.member("nodes") {
        Some(Value::Array(nodes)) => nodes,
        _ => &[],
    }
}

/// How far an estimate of a saved item looks past the item itself.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// Whether it fits, alone: nothing of the open Performance is read, and `seamless` and `fades` say nothing.
    Alone,
    Beside,
    /// And what a switch to it gives up.
    Steps,
}

/// Per-plugin-build measurement (`Session::Measurement`, session.h).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Measurement {
    pub cpu: f64,
    pub rest: f64,
    pub voice: f64,
    pub voices: u32,
    pub memory: u64,
    pub samples: u32,
    pub declared: u64,
    pub contexts: u32,
    pub per_context: u64,
    pub sounds: u32,
    pub day: u32,
    pub earlier: bool,
}

/// Each part's downstream buses (by `"part <id>"`).
pub(crate) type Feeds = BTreeMap<String, Vec<String>>;

/// Busiest sustained load tracker (`BusiestLoad`, busiest_load.h).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BusiestLoad {
    recent: [f64; Self::WINDOW],
    ticks: u64,
    pub fast: f64,
}

impl BusiestLoad {
    pub const WINDOW: usize = 5;
    pub const FAST_BLOCKS: f64 = 400.0;

    /// A tick's share over its blocks; false until the window is full.
    pub fn add(&mut self, share: f64, blocks: u64) -> bool {
        let slot = (self.ticks % Self::WINDOW as u64) as usize;
        if let Some(entry) = self.recent.get_mut(slot) {
            *entry = share;
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks < Self::WINDOW as u64 {
            return false;
        }
        let mut sorted = self.recent;
        sorted.sort_by(f64::total_cmp);
        let med = sorted.get(Self::WINDOW / 2).copied().unwrap_or(0.0);
        self.fast += (med - self.fast) * (blocks as f64 / Self::FAST_BLOCKS).min(1.0);
        true
    }
}

/// Per-node runtime learning state (`Session::Learning`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Learning {
    blocks: u64,
    cpu: f64,
    seen: u64,
    settle: u64,
    restarts: u64,
    misses: u64,
    rest_n: u32,
    voice_n: u32,
    busiest: BusiestLoad,
}

/// Raw tick sample fed into `record_sample`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SampleInput {
    pub total_blocks: u64,
    pub total_cpu_us: f64,
    pub restarts: u64,
    pub deadline_misses: u64,
    pub voices: u32,
    pub silent: bool,
    pub sounds: u32,
}

/// Callback notified when an app is let go so its host can tell it to save before closing.
pub type AppLetGoCallback = Box<dyn FnMut(&str) + Send>;

/// Callback queried to check whether an app currently holds an open connection (`Control::onAppRunning`).
pub type AppRunningCallback = Box<dyn Fn(&str) -> bool + Send>;

/// Budget and app-memory state owned by `Session`.
#[derive(Default)]
pub(super) struct State {
    budget: Budget,
    shell: u64,
    measured: BTreeMap<String, Measurement>,
    states: BTreeMap<String, String>,
    /// This process's growth as an in-process plugin loaded (loadedBytes_), its memory where it has no process of its own.
    pub(in crate::session) loaded_bytes: BTreeMap<u32, u64>,
    pub(in crate::session) state_of: BTreeMap<u32, String>,
    measurements_loaded: bool,
    measurements_changed: bool,
    measurements_saved: Option<Instant>,
    measure_ticks: u64,
    learning: BTreeMap<u32, Learning>,
    running: Vec<AppMemory>,
    always_available: Vec<AppMemory>,
    recent: Vec<RecentApp>,
    ending: Vec<AppMemory>,
    use_clock: u64,
    app_let_go: Option<AppLetGoCallback>,
    pub(super) app_running: Option<AppRunningCallback>,
    residents_tended: Option<Instant>,
    /// When the kernel was last told what is held (order_memory); None: at the next service tick.
    pub(super) memory_ordered: Option<Instant>,
    #[cfg(test)]
    measurements_path: Option<PathBuf>,
    /// The OS pressure trigger, present exactly while memory classes have one armed.
    pressure: Option<crate::sys::MemoryPressure>,
    /// The cgroup v2 subtree the apps are in, with memory classes (Linux), and its count of apps grown past their reservation
    /// (memory.events' `high`) when last read.
    apps_cgroup: Option<PathBuf>,
    apps_high: Option<u64>,
}

/// Where the apps' cgroups are: OSCAIRN_APPS_CGROUP, or the engine's own subtree (OSCAIRN_CGROUP) where they share one.
fn apps_cgroup() -> Option<PathBuf> {
    ["OSCAIRN_APPS_CGROUP", "OSCAIRN_CGROUP"].iter().filter_map(std::env::var_os).find(|c| !c.is_empty()).map(PathBuf::from)
}

/// The `high` count of a cgroup's memory.events, its children's in it.
fn high_events(cgroup: &Path) -> Option<u64> {
    fs::read_to_string(cgroup.join("memory.events")).ok()?.lines().find_map(|l| l.strip_prefix("high ")?.trim().parse().ok())
}

fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

fn measurements_file() -> Option<PathBuf> {
    files::data_home().ok().map(|h| h.join("measurements.json"))
}

/// The worker binary's code, which every worker holds and shares: counted once, beside the plugins, since a worker's
/// measurement leaves it out. Read once per worker program.
fn worker_code() -> u64 {
    static CODE: std::sync::Mutex<(String, u64)> = std::sync::Mutex::new((String::new(), 0));
    let worker = oscairn_engine_core::placement_policy().worker;
    let mut code = CODE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if worker != code.0 {
        let bytes = if worker.is_empty() { 0 } else { crate::sys::worker_code_bytes(Path::new(&worker)) };
        *code = (worker, bytes);
    }
    code.1
}

fn read_bounded(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut out = Vec::new();
    let read = file.take(limit.saturating_add(1)).read_to_end(&mut out).ok()?;
    if read as u64 > limit {
        return None;
    }
    Some(out)
}

fn today_days() -> u32 {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    (secs / 86_400).min(u64::from(u32::MAX)) as u32
}

/// A build's code: a file's size, or a bundle's binaries' (macOS `Contents/MacOS`, `.so`, `.dylib`).
fn code_bytes(path: &str) -> u64 {
    if path.is_empty() {
        return 0;
    }
    let root = Path::new(path);
    let Ok(meta) = fs::metadata(root) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let in_macos = p.parent().and_then(Path::file_name).is_some_and(|n| n == "MacOS");
            let ext = p.extension().and_then(|e| e.to_str());
            if !(in_macos || matches!(ext, Some("so" | "dylib"))) {
                continue;
            }
            if let Ok(m) = entry.metadata() {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

/// A key's plugin id with the `'@'` (`"<id>@"`).
fn id_of(key: &str) -> String {
    match key.find('@') {
        Some(pos) => key.get(..=pos).unwrap_or("").to_owned(),
        None => key.to_owned(),
    }
}

/// A key's version (`"<id>@<version>[ <digest>][#<declared>]"`).
fn version_of(key: &str) -> &str {
    let rest = match key.find('@') {
        Some(pos) => key.get(pos + 1..).unwrap_or(""),
        None => "",
    };
    match rest.find([' ', '#']) {
        Some(end) => rest.get(..end).unwrap_or(""),
        None => rest,
    }
}

fn json_number(v: Option<&Value>, key: &str) -> Option<f64> {
    let Some(Value::Number(text)) = v.and_then(|obj| obj.member(key)) else { return None };
    text.parse::<f64>().ok()
}

fn json_str(v: Option<&Value>) -> &str {
    match v {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    }
}

fn json_num_or_zero(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(text)) => text.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// A plugin never measured here: its declared memory, else its package's `estimate.json`,
/// else the worker floor and its build's code.
fn declared_cost(key: &str, name: &str, plugin: &str, path: &str, declared: u64) -> Cost {
    if let Some(rest) = key.strip_prefix(plugin).and_then(|s| s.strip_prefix('@')) {
        let version = match rest.find([' ', '#']) {
            Some(end) => rest.get(..end).unwrap_or(""),
            None => rest,
        };
        if let Ok(home) = files::data_home() {
            let folder = plugin_folder_name(plugin, version);
            let plat = platform();
            for format in ["clap", "lv2"] {
                let file = home.join("Plugins").join(format).join(&folder).join(&plat).join("estimate.json");
                let Some(bytes) = read_bounded(&file, MAX_ESTIMATE_JSON_BYTES) else { continue };
                let Some(doc) = json::parse(&bytes) else { continue };
                let cpu = json_number(Some(&doc), "cpu").unwrap_or(-1.0);
                let memory = json_number(Some(&doc), "memory").unwrap_or(-1.0);
                if (0.0..=64.0).contains(&cpu) && (0.0..=MAX_MEMORY_VALUE).contains(&memory) {
                    return Cost {
                        name: name.to_owned(),
                        plugin: plugin.to_owned(),
                        cpu,
                        memory: if declared != 0 { declared } else { memory as u64 },
                        measured: false,
                        part: String::new(),
                        certain: true,
                        rest: cpu,
                        earlier: false,
                    };
                }
            }
        }
    }
    Cost {
        name: name.to_owned(),
        plugin: plugin.to_owned(),
        cpu: UNMEASURED_CPU,
        memory: if declared != 0 { declared } else { WORKER_FLOOR.saturating_add(code_bytes(path)) },
        measured: false,
        part: String::new(),
        certain: false,
        rest: 0.0,
        earlier: false,
    }
}

fn median_lower(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values.get((values.len() - 1) / 2).copied().unwrap_or(0.0)
}

/// FNV-1a over a folder's files, their paths and bytes in path order; empty past 16 MiB or unreadable.
pub(crate) fn state_digest(folder: &Path) -> String {
    let mut files = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { return String::new() };
        for entry in entries {
            let Ok(entry) = entry else { return String::new() };
            let p = entry.path();
            let Ok(ft) = entry.file_type() else { return String::new() };
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                files.push(p);
            }
        }
    }
    if files.is_empty() {
        return String::new();
    }
    files.sort();
    let mut h: u64 = 1469598103934665603;
    let mut total_bytes: u64 = 0;
    let mut add = |data: &[u8]| {
        for &b in data {
            h ^= u64::from(b);
            h = h.wrapping_mul(1099511628211);
        }
    };
    for f in files {
        let Ok(rel) = f.strip_prefix(folder) else { return String::new() };
        let name = rel.to_string_lossy().replace('\\', "/");
        add(name.as_bytes());
        add(&[0]);
        let Ok(meta) = fs::metadata(&f) else { return String::new() };
        total_bytes = total_bytes.saturating_add(meta.len());
        if total_bytes > MAX_STATE_DIGEST_BYTES {
            return String::new();
        }
        let Some(data) = read_bounded(&f, MAX_STATE_DIGEST_BYTES) else { return String::new() };
        add(&data);
    }
    format!("{h:016x}")
}

/// One reading of an instance's memory into its measurement (`Session::measure`): `holds` sounds in it, `again` when another
/// instance of the plugin was read this tick. With the fewest sounds seen it is the instance's memory; what each sound past
/// those adds is the most seen, at least a byte (`shared` instances only). Returns whether the measurement changed.
fn record_memory(m: &mut Measurement, bytes: u64, holds: u32, again: bool, shared: bool) -> bool {
    if bytes == 0 {
        return false;
    }
    let was = (m.memory, m.sounds, m.per_context);
    let bytes = if again && holds == m.sounds { bytes.max(m.memory) } else { bytes };
    let mut learn = |more: u64, of: u32, fewer: u64, than: u32| {
        m.per_context = m.per_context.max((more.saturating_sub(fewer) / u64::from(of.saturating_sub(than).max(1))).max(1));
    };
    if m.memory != 0 && shared && holds > m.sounds {
        learn(bytes, holds, m.memory, m.sounds);
    } else {
        if m.memory != 0 && shared && holds < m.sounds {
            learn(m.memory, m.sounds, bytes, holds); // what the figure it replaces says
        }
        (m.memory, m.sounds) = (bytes, holds);
    }
    was != (m.memory, m.sounds, m.per_context)
}

/// Further part of a shared instance (`Session::furtherPart`, budget.cpp).
pub(crate) fn further_part(m: Option<&Measurement>, rank: u32, declared: u64) -> Option<u64> {
    if let Some(m) = m {
        if m.memory != 0 && rank < m.sounds {
            return Some(0);
        }
    }
    if declared == 0 {
        return None;
    }
    let guess = match m {
        Some(m) if m.per_context != 0 => m.per_context,
        _ => declared.saturating_mul(5) / 2,
    };
    let capped = match m {
        Some(m) if m.memory != 0 => m.memory.min(guess),
        _ => guess,
    };
    Some(declared.max(capped))
}

fn usable_audio_cores() -> u32 {
    if let Ok(text) = std::env::var("OSCAIRN_AUDIO_CORES") {
        if let Ok(n) = text.trim().parse::<u32>() {
            if n > 0 {
                return n;
            }
        }
    }
    let total = std::thread::available_parallelism().map_or(1, usize::from);
    (total.saturating_sub(1)).max(1).min(u32::MAX as usize) as u32
}

/// Longest chain through `feeds`, guarded against cycles in hostile documents.
fn longest_of(chains: &BTreeMap<String, f64>, mut alone: f64, feeds: &Feeds) -> f64 {
    fn through(part: &str, chains: &BTreeMap<String, f64>, feeds: &Feeds, way: &mut BTreeMap<String, f64>, visiting: &mut BTreeSet<String>) -> f64 {
        if let Some(&cached) = way.get(part) {
            return cached;
        }
        if !visiting.insert(part.to_owned()) {
            return 0.0;
        }
        let mut next = 0.0f64;
        if let Some(buses) = feeds.get(part) {
            for bus in buses {
                next = next.max(through(bus, chains, feeds, way, visiting));
            }
        }
        visiting.remove(part);
        let total = chains.get(part).copied().unwrap_or(0.0) + next;
        way.insert(part.to_owned(), total);
        total
    }
    let mut way = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    for part in chains.keys() {
        alone = alone.max(through(part, chains, feeds, &mut way, &mut visiting));
    }
    alone
}

/// Formats a float concisely like `%.6g` in C++ `saveMeasurements`.
fn format_g6(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    let abs = v.abs();
    if !(1e-4..1e6).contains(&abs) {
        let s = format!("{v:.5e}");
        if let Some((mant, exp)) = s.split_once('e') {
            let trimmed = mant.trim_end_matches('0').trim_end_matches('.');
            return format!("{trimmed}e{exp}");
        }
        return s;
    }
    let digits = abs.log10().floor() as i32;
    let prec = (5 - digits).max(0) as usize;
    let s = format!("{v:.prec$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// Updates `m` and `learning` from one service tick's sample (`Session::measure` core).
/// Returns whether the measurement changed enough to mark `measurements.json` dirty.
pub(crate) fn record_sample(m: &mut Measurement, learning: &mut Learning, sample: SampleInput, rate: f64, frames: u32, today: u32) -> bool {
    if frames == 0 || rate <= 0.0 {
        return false;
    }
    let block_us = f64::from(frames) / rate * 1e6;
    let was = m.cpu;
    let was_rest = m.rest;
    let was_voice = m.voice;
    let mut changed = false;

    if sample.total_blocks < learning.blocks || sample.total_cpu_us < learning.cpu || sample.restarts != learning.restarts {
        let restarted = sample.restarts != learning.restarts && learning.blocks != 0;
        learning.blocks = 0;
        learning.seen = 0;
        learning.restarts = sample.restarts;
        learning.busiest = BusiestLoad::default();
        learning.settle = if restarted { (RESTART_SECONDS * rate / f64::from(frames)) as u64 } else { 0 };
    }
    let prev_misses = std::mem::replace(&mut learning.misses, sample.deadline_misses);
    let starting = sample.deadline_misses != prev_misses && (learning.seen as f64) * f64::from(frames) < 2.0 * rate;
    let blocks = if learning.blocks != 0 { sample.total_blocks - learning.blocks } else { 0 };
    let each = if blocks != 0 { (sample.total_cpu_us - learning.cpu) / blocks as f64 } else { 0.0 };
    learning.blocks = sample.total_blocks;
    learning.cpu = sample.total_cpu_us;
    learning.seen = learning.seen.saturating_add(blocks);
    let sounds = sample.sounds.max(1);

    let gate = WARMUP_BLOCKS.max(learning.settle).saturating_add(blocks);
    if blocks != 0 && learning.seen >= gate && !starting && each <= block_us && (blocks as f64) * f64::from(frames) <= LONG_TICK_SECONDS * rate {
        let share = each / block_us / f64::from(sounds);
        let weight = |n: &mut u32| -> f64 {
            let w = (1.0 / (f64::from(*n) + 1.0)).max((blocks as f64 / REST_BLOCKS).min(1.0));
            *n = n.saturating_add(1);
            w
        };
        if learning.busiest.add(share, blocks) {
            m.cpu = learning.busiest.fast.max(m.cpu * (-(blocks as f64) / FALL_BLOCKS).exp());
        }
        m.samples = (u64::from(m.samples).saturating_add(blocks)).min(1_000_000_000) as u32;
        if today != m.day {
            m.day = today;
            changed = true;
        }
        if sample.voices == 0 && sample.silent {
            if learning.rest_n == 0 && m.rest > 0.0 {
                learning.rest_n = SEED_SAMPLES;
            }
            let w = weight(&mut learning.rest_n);
            m.rest += (share - m.rest) * w;
        } else if sample.voices != 0 && sample.voices != u32::MAX {
            if learning.voice_n == 0 && m.voice > 0.0 {
                learning.voice_n = SEED_SAMPLES;
            }
            let rest_off = if learning.rest_n >= ENOUGH_SAMPLES { m.rest } else { 0.0 };
            let per_voice = (share - rest_off).max(0.0) * f64::from(sounds) / f64::from(sample.voices);
            let w = weight(&mut learning.voice_n);
            m.voice += (per_voice - m.voice) * w;
            m.voices = m.voices.max(sample.voices);
        }
    }
    if (m.rest - was_rest).abs() > 1e-4 || (m.voice - was_voice).abs() > 1e-5 || (m.cpu - was).abs() > 1e-4 {
        changed = true;
    }
    changed
}

/// The bytes of `/proc/meminfo` that plugins can use; 0 where it does not say. Not the free part of the kernel's CMA reserve:
/// MemAvailable counts it, but it was still free when the kernel killed workers for want of memory (issue 901).
fn usable_memory(meminfo: &str) -> u64 {
    let kb = |name: &str| meminfo.lines().find_map(|l| l.strip_prefix(name)?.split_whitespace().next()?.parse::<u64>().ok());
    // At least 1 KiB: 0 is "not known", for which nothing is let go.
    kb("MemAvailable:").map_or(0, |available| available.saturating_sub(kb("CmaFree:").unwrap_or(0)).max(1).saturating_mul(1024))
}

impl Session {
    /// Current resource budget.
    pub fn budget(&self) -> Budget {
        self.budget.budget
    }

    /// Whether RFC 0025 memory classes are active (`Session::memoryClasses`).
    pub fn memory_classes(&self) -> bool {
        self.budget.budget.cpu > 0.0 && self.budget.budget.device > 0
    }

    /// `Session::setBudget`.
    pub fn set_budget(&mut self, budget: Budget) -> Result<(), String> {
        if budget.app_cap != 0 && budget.device != 0 && budget.app_cap > budget.device {
            return Err("a budget's cap on apps' reservations is within the device's memory".into());
        }
        if !budget.cpu.is_finite() || budget.cpu < 0.0 || budget.cpu > 64.0 {
            return Err("a budget's cpu is a share of the audio thread's time, 0 to 64".into());
        }
        if budget.device != 0
            && (budget.system > budget.device
                || budget.floor > budget.device - budget.system
                || budget.margin > budget.device - budget.system - budget.floor)
        {
            return Err("a budget's system share, floor and margin must fit the device's memory".into());
        }
        self.budget.budget = budget;
        if budget.cpu > 0.0 {
            self.load_measurements();
        }
        let classes = self.memory_classes();
        if classes {
            self.evict_opportunistic();
        }
        // budget.cpp:378: arm on the memory-classes transition, and retry if no trigger was available.
        if classes != self.budget.pressure.is_some() {
            self.budget.pressure = if classes { crate::sys::MemoryPressure::arm(true) } else { None };
        }
        self.budget.apps_cgroup = if classes { apps_cgroup() } else { None };
        Ok(())
    }

    /// `Session::pollPressure`: apply one report per Linux notification, or each macOS callback count.
    pub(super) fn poll_pressure(&mut self) {
        let reports = self.budget.pressure.as_ref().map_or(0, crate::sys::MemoryPressure::poll);
        for _ in 0..reports {
            if !self.memory_pressure() {
                break;
            }
        }
    }

    /// RFC 0025, Linux: an app grown past its reservation since this was last asked lets one more item go, before memory is
    /// short enough for the pressure trigger.
    fn poll_apps_growth(&mut self) {
        let Some(high) = self.budget.apps_cgroup.as_deref().and_then(high_events) else { return };
        if self.budget.apps_high.replace(high).is_some_and(|before| high > before) {
            self.memory_pressure();
        }
    }

    /// `Session::orderMemory`.
    pub(super) fn order_memory(&mut self) {
        let now = Instant::now();
        if self.budget.memory_ordered.is_some_and(|t| now < t + Duration::from_secs(1)) {
            return;
        }
        self.budget.memory_ordered = Some(now);
        self.poll_apps_growth();
        let p = &self.performance;
        let next = p.prepared.as_deref();
        let (cut, committed) = if p.prepared_opportunistic { (next, None) } else { (None, next) };
        let mut lanes: BTreeSet<_> = p.warm.iter().filter_map(|w| w.host.as_ref()).map(|h| h.lane()).collect();
        for e in p.prepared_more.iter().chain(cut) {
            lanes.extend(e.lanes());
        }
        for lane in self.graph.nodes().map(|(_, n)| n.host.lane()).chain(committed.into_iter().flat_map(|e| e.lanes())) {
            lanes.remove(&lane);
        }
        lanes.remove(&std::ptr::null()); // in the engine's process
        oscairn_engine_core::order_memory(&lanes.into_iter().collect::<Vec<_>>());
    }

    /// `Session::setShellMemory`.
    pub fn set_shell_memory(&mut self, bytes: u64) -> Result<(), String> {
        let b = self.budget.budget;
        if b.device != 0 && b.system.saturating_add(bytes).saturating_add(b.floor).saturating_add(b.margin) > b.device {
            return Err("the UI's memory does not fit beside the system's share, the floor and the margin".into());
        }
        self.budget.shell = bytes;
        if self.memory_classes() {
            self.evict_opportunistic();
        }
        Ok(())
    }

    /// `Session::reservedMemory`.
    pub(crate) fn reserved_memory(&self, closed_always_available: bool) -> u64 {
        let mut n = self.budget.budget.system.saturating_add(self.budget.shell).saturating_add(worker_code());
        for a in &self.budget.running {
            n = n.saturating_add(a.reserve);
        }
        if closed_always_available {
            for a in &self.budget.always_available {
                if !self.budget.running.iter().any(|r| r.app == a.app) {
                    n = n.saturating_add(a.reserve);
                }
            }
        }
        n
    }

    /// `Session::memoryCeiling`.
    pub(crate) fn memory_ceiling(&self) -> u64 {
        let b = self.budget.budget;
        if !self.memory_classes() {
            return if b.memory == 0 { 0 } else { b.memory.saturating_sub(worker_code()).max(1) };
        }
        let held = self.reserved_memory(true).saturating_add(b.margin);
        if held < b.device {
            b.device - held
        } else {
            1 // 1 byte: nothing fits
        }
    }

    /// `budget_.cpu > 0 ? memoryCeiling() : 0` (used by `Session::admitRecording`).
    pub(crate) fn recording_ceiling(&self) -> u64 {
        if self.budget.budget.cpu > 0.0 { self.memory_ceiling() } else { 0 }
    }

    /// `Session::warmMemory`.
    pub(crate) fn warm_memory(&self) -> u64 {
        // shortcut: a plugin in the engine's process reports no memory of its own, so only workers' count; measure in-process plugins by key if they matter.
        self.performance.warm.iter().filter_map(|w| w.host.as_ref()).map(|h| h.resident_bytes()).fold(0, u64::saturating_add)
    }

    /// `Session::committedMemory`.
    pub(crate) fn committed_memory(&self) -> u64 {
        let mut n = 0u64;
        for (&node, name) in &self.nodes {
            n = n.saturating_add(self.node_cost(node, name, 0).memory);
        }
        for &node in &self.performance.leaving {
            if self.graph.node(node).is_some() {
                n = n.saturating_add(self.node_cost(node, "", 0).memory);
            }
        }
        if let Some(p) = &self.performance.prepared {
            if !self.performance.prepared_opportunistic {
                n = n.saturating_add(p.estimated_memory);
            }
        }
        // shortcut: in-process prepared hosts count estimated_memory, not worker RSS.
        n.saturating_add(self.recording.recorder.committed_bytes())
    }
    /// `Session::memoryRoom`: what the incoming graph's declared states may use beside it.
    pub(crate) fn memory_room(&self, graph: &Graph, beside: &[u32]) -> u64 {
        let ceiling = if self.budget.budget.cpu > 0.0 { self.memory_ceiling() } else { 0 };
        if ceiling == 0 {
            return 0;
        }
        let mut used = self.recording.recorder.committed_bytes();
        for &node in beside {
            if graph.contains(node) {
                used = used.saturating_add(self.node_cost_in(graph, node, "", 0).memory);
            }
        }
        if used < ceiling { ceiling - used } else { 1 }
    }
    /// `Session::memoryRoom()`: what a plugin or sound added to the open graph may declare.
    pub(super) fn open_memory_room(&self) -> u64 {
        let open: Vec<_> = self.nodes.keys().copied().collect();
        self.memory_room(&self.graph, &open)
    }

    /// `Session::evictOpportunistic`.
    pub(crate) fn evict_opportunistic(&mut self) {
        if !self.memory_classes() {
            return;
        }
        let used = self.reserved_memory(false).saturating_add(self.budget.budget.margin).saturating_add(self.committed_memory());
        let room = self.budget.budget.device.saturating_sub(used);
        let next = self.performance.prepared.as_ref().filter(|_| self.performance.prepared_opportunistic).map_or(0, |p| p.estimated_memory);
        let more = |s: &Self| s.performance.prepared_more.iter().fold(next, |n, p| n.saturating_add(p.estimated_memory));
        // The instances kept warm, least recently used first.
        let (mut bytes, beside) = (self.warm_memory(), more(self));
        self.let_go(|w| {
            if bytes.saturating_add(beside) <= room {
                return false;
            }
            bytes = bytes.saturating_sub(w.host.as_ref().map_or(0, |h| h.resident_bytes()));
            true
        });
        // The further entries prepared ahead, the farthest first, beside what is still kept warm.
        while !self.performance.prepared_more.is_empty() && self.warm_memory().saturating_add(more(self)) > room {
            eprintln!("oscairn: let go of a further entry prepared ahead: its memory is needed");
            self.performance.prepared_more.pop();
        }
        if next == 0 || self.warm_memory().saturating_add(more(self)) <= room {
            return;
        }
        eprintln!("oscairn: let go of the next entry prepared to cut: its memory is needed");
        self.performance.prepared = None;
        self.performance.prepared_opportunistic = false;
    }

    /// `Session::memoryPressure`: one stage let go per report, as the C++: the instances kept warm, else the farthest
    /// further entry prepared ahead, else the next entry prepared (opportunistic or committed; it loads when cued).
    pub fn memory_pressure(&mut self) -> bool {
        if !self.performance.warm.is_empty() {
            eprintln!("oscairn: memory short: let go of {} plugin instances kept warm", self.performance.warm.len());
            self.let_go(|_| true);
            return true;
        }
        if self.performance.prepared_more.pop().is_some() {
            eprintln!("oscairn: memory short: let go of a further entry prepared ahead");
            return true;
        }
        if self.performance.prepared.is_none() {
            return false;
        }
        eprintln!(
            "{}",
            if self.performance.prepared_opportunistic {
                "oscairn: memory short: let go of the next entry prepared to cut"
            } else {
                "oscairn: memory short, past the estimates: let go of the next entry prepared ahead; it loads when it is cued"
            }
        );
        self.performance.prepared = None;
        self.performance.prepared_opportunistic = false;
        true
    }

    /// `Session::setAlwaysAvailable`.
    pub fn set_always_available(&mut self, apps: Vec<AppMemory>) -> Result<(), String> {
        if apps.len() > MAX_RUNNING_APPS {
            return Err(format!("at most {MAX_RUNNING_APPS} always-available apps can be retained"));
        }
        if apps.iter().any(|a| a.app.len() > MAX_APP_NAME_BYTES) {
            return Err(format!("an app name is at most {MAX_APP_NAME_BYTES} bytes"));
        }
        if self.memory_classes() {
            let mut added = 0u64;
            for a in &apps {
                let already = self.budget.always_available.iter().any(|x| x.app == a.app) || self.budget.running.iter().any(|x| x.app == a.app);
                if !already {
                    added = added.saturating_add(a.reserve);
                }
            }
            let b = self.budget.budget;
            let need = self.reserved_memory(true).saturating_add(added).saturating_add(self.committed_memory().max(b.floor)).saturating_add(b.margin);
            if added != 0 && need > b.device {
                return Err(format!(
                    "the always-available apps need {} MiB more than this device has beside the Performances' floor and what is reserved",
                    added >> 20
                ));
            }
        }
        self.budget.always_available = apps;
        self.evict_opportunistic();
        Ok(())
    }

    /// `Session::launchApp`.
    pub fn launch_app(&mut self, app: AppMemory, drop_next: bool) -> Result<AppLaunch, String> {
        if app.app.is_empty() {
            return Err("an app launch names the app".into());
        }
        if app.app.len() > MAX_APP_NAME_BYTES {
            return Err(format!("an app name is at most {MAX_APP_NAME_BYTES} bytes"));
        }
        if self.budget.running.iter().any(|a| a.app == app.app) {
            return Ok(AppLaunch { admitted: true, ..AppLaunch::default() });
        }
        if self.budget.running.len() >= MAX_RUNNING_APPS {
            return Err(format!("at most {MAX_RUNNING_APPS} apps can be retained"));
        }
        let always = self.budget.always_available.iter().find(|a| a.app == app.app).cloned();
        if !self.memory_classes() || always.is_some() {
            let mut entry = always.unwrap_or(app);
            self.budget.use_clock = self.budget.use_clock.saturating_add(1);
            entry.used = self.budget.use_clock;
            self.used_now(&entry.app);
            self.budget.running.push(entry);
            self.evict_opportunistic();
            return Ok(AppLaunch { admitted: true, ..AppLaunch::default() });
        }
        let b = self.budget.budget;
        let reserved = self.reserved_memory(true);
        let committed = self.committed_memory();
        let fits = |committed: u64| reserved.saturating_add(app.reserve).saturating_add(committed.max(b.floor)).saturating_add(b.margin) <= b.device;
        if !fits(committed) {
            let next = if self.performance.prepared.is_some() && !self.performance.prepared_opportunistic {
                self.performance.prepared.as_ref().map_or(0, |p| p.estimated_memory)
            } else {
                0
            };
            if next != 0 && fits(committed.saturating_sub(next)) {
                if !drop_next {
                    return Ok(AppLaunch {
                        admitted: false,
                        offer_next: true,
                        reason: format!(
                            "needs {} MiB; letting the next entry, prepared ahead, go would make room (it then loads when you go to it)",
                            app.reserve >> 20
                        ),
                    });
                }
                self.performance.prepared = None;
                self.performance.prepared_opportunistic = false;
            } else {
                let held = reserved.saturating_add(committed.max(b.floor)).saturating_add(b.margin);
                let free = b.device.saturating_sub(held);
                let short = app.reserve.saturating_sub(free);
                let mut closable = self.evictable();
                closable.sort_by_key(|a| a.reserve);
                let mut names = String::new();
                for a in &closable {
                    if a.reserve >= short {
                        if !names.is_empty() {
                            names.push_str(" or ");
                        }
                        names.push_str(&format!("{} ({})", a.app, a.reserve >> 20));
                    }
                }
                if names.is_empty() {
                    for a in &closable {
                        if !names.is_empty() {
                            names.push_str(" and ");
                        }
                        names.push_str(&format!("{} ({})", a.app, a.reserve >> 20));
                    }
                }
                let suffix = if names.is_empty() { String::new() } else { format!("; close {names}") };
                return Ok(AppLaunch {
                    admitted: false,
                    offer_next: false,
                    reason: format!("needs {} MiB, {} free for apps{suffix}", app.reserve >> 20, free >> 20),
                });
            }
        }
        let mut entry = app;
        self.budget.use_clock = self.budget.use_clock.saturating_add(1);
        entry.used = self.budget.use_clock;
        self.used_now(&entry.app);
        self.budget.running.push(entry);
        self.evict_opportunistic();
        Ok(AppLaunch { admitted: true, ..AppLaunch::default() })
    }

    /// `Session::appClosed`.
    pub fn app_closed(&mut self, app: &str) {
        self.budget.running.retain(|a| a.app != app);
        self.budget.ending.retain(|a| a.app != app);
        // One let go stays listed when its process ends.
        self.budget.recent.retain(|a| a.app != app || a.let_go);
    }

    /// `Session::evictable`: running apps not reserved, not locked, not always-available, LRU first.
    pub fn evictable(&self) -> Vec<AppMemory> {
        let mut out: Vec<AppMemory> = self
            .budget
            .running
            .iter()
            .filter(|a| a.reason.is_empty() && !a.locked && !self.budget.always_available.iter().any(|x| x.app == a.app))
            .cloned()
            .collect();
        out.sort_by_key(|a| a.used);
        out
    }

    /// `Session::reserveApp`.
    pub fn reserve_app(&mut self, app: &str, reason: &str) -> Result<(), String> {
        let Some(pos) = self.budget.running.iter().position(|a| a.app == app) else {
            return Err(format!("{app} is not running, so it has nothing to reserve"));
        };
        if reason.is_empty() {
            if let Some(entry) = self.budget.running.get_mut(pos) {
                entry.reason.clear();
            }
            return Ok(());
        }
        if reason.len() > 64 {
            return Err("a reservation names why, 1 to 64 characters (playing, recording)".into());
        }
        let target_reserve = self.budget.running.get(pos).map_or(0, |a| a.reserve);
        let mut held = target_reserve;
        for (i, a) in self.budget.running.iter().enumerate() {
            if i != pos && !a.reason.is_empty() {
                held = held.saturating_add(a.reserve);
            }
        }
        let cap = self.budget.budget.app_cap;
        if cap != 0 && held > cap {
            return Err(format!(
                "{app} cannot reserve itself for {reason}: apps' own reservations would hold {} MiB where this device allows {} MiB",
                held >> 20,
                cap >> 20
            ));
        }
        if let Some(entry) = self.budget.running.get_mut(pos) {
            entry.reason = reason.to_owned();
        }
        Ok(())
    }

    /// `Session::usedNow`: the first of the recent apps.
    fn used_now(&mut self, app: &str) {
        const MOST: usize = 32;
        self.budget.recent.retain(|a| a.app != app);
        self.budget.recent.insert(0, RecentApp { app: app.to_owned(), let_go: false });
        self.budget.recent.truncate(MOST);
    }

    /// `Session::appFront`.
    pub fn app_front(&mut self, app: &str) {
        self.used_now(app);
        for a in &mut self.budget.running {
            if a.app == app {
                self.budget.use_clock = self.budget.use_clock.saturating_add(1);
                a.used = self.budget.use_clock;
            }
        }
    }

    /// `Session::appEnded`.
    pub fn app_ended(&mut self, app: &str) {
        if let Some(pos) = self.budget.ending.iter().position(|a| a.app == app) {
            self.budget.ending.remove(pos);
        }
    }

    /// `Session::lockApp`.
    pub fn lock_app(&mut self, app: &str, locked: bool) -> Result<(), String> {
        let Some(entry) = self.budget.running.iter_mut().find(|a| a.app == app) else {
            return Err(format!("{app} is not running, so it cannot be locked"));
        };
        entry.locked = locked;
        Ok(())
    }

    /// `Session::letGoApp`.
    pub fn let_go_app(&mut self, app: &str, force: bool) -> Result<(), String> {
        let Some(held) = self.budget.running.iter().find(|a| a.app == app).cloned() else {
            // The shell's own, or let go before: only listed.
            let listed = self.budget.recent.len();
            self.budget.recent.retain(|a| a.app != app);
            return if self.budget.recent.len() < listed { Ok(()) } else { Err(format!("{app} is not running")) };
        };
        if !force && (held.locked || !held.reason.is_empty()) {
            let state = if held.locked { "locked".to_owned() } else { format!("reserved for {}", held.reason) };
            return Err(format!("{app} is {state}: only the player's override lets it go"));
        }
        if let Some(cb) = self.budget.app_let_go.as_mut() {
            cb(app);
            self.budget.ending.push(held);
        }
        self.budget.running.retain(|a| a.app != app);
        self.budget.recent.retain(|a| a.app != app);
        Ok(())
    }

    /// `Session::onAppLetGo`.
    pub fn on_app_let_go(&mut self, notify: Option<AppLetGoCallback>) {
        self.budget.app_let_go = notify;
    }

    /// `Session::onAppRunning`.
    pub fn on_app_running(&mut self, check: Option<AppRunningCallback>) {
        self.budget.app_running = check;
    }

    /// Temporarily swaps the app lifecycle callbacks while `LocalServer::poll` runs, returning the previous ones.
    pub(crate) fn swap_app_callbacks(
        &mut self,
        let_go: Option<AppLetGoCallback>,
        running: Option<AppRunningCallback>,
    ) -> (Option<AppLetGoCallback>, Option<AppRunningCallback>) {
        (std::mem::replace(&mut self.budget.app_let_go, let_go), std::mem::replace(&mut self.budget.app_running, running))
    }

    pub(super) fn is_app_running(&self, app: &str) -> bool {
        self.budget.app_running.as_ref().is_some_and(|check| check(app))
    }

    /// `Session::memoryState`.
    pub fn memory_state(&self) -> MemoryState {
        let b = self.budget.budget;
        MemoryState {
            device: b.device,
            reserved: if self.memory_classes() { self.reserved_memory(true) } else { 0 },
            share: self.memory_ceiling(),
            floor: b.floor,
            margin: b.margin,
            committed: self.committed_memory(),
            opportunistic: {
                let next = self.performance.prepared.as_ref().filter(|_| self.performance.prepared_opportunistic).map_or(0, |p| p.estimated_memory);
                self.performance.prepared_more.iter().fold(next.saturating_add(self.warm_memory()), |n, p| n.saturating_add(p.estimated_memory))
            },
            available: b.available,
            system_available: Self::system_available(),
            shell: self.budget.shell,
            running: self.budget.running.clone(),
            always_available: self.budget.always_available.clone(),
            recent: self.budget.recent.clone(),
            next_prepared: self.performance.prepared.is_some(),
            next_committed: self.performance.prepared.is_some() && !self.performance.prepared_opportunistic,
        }
    }

    /// The memory the system has for plugins: Linux's `MemAvailable` less `CmaFree` (or `OSCAIRN_MEMINFO`'s, on any platform);
    /// 0 where it is not known.
    pub fn system_available() -> u64 {
        let env = std::env::var_os("OSCAIRN_MEMINFO").filter(|v| !v.is_empty());
        let path: PathBuf = match env {
            Some(v) => PathBuf::from(v),
            None if cfg!(target_os = "linux") => PathBuf::from("/proc/meminfo"),
            None => return 0,
        };
        fs::read_to_string(path).map_or(0, |text| usable_memory(&text))
    }

    /// `Session::releaseResidents`.
    pub fn release_residents(&mut self) -> Released {
        let instances = self.performance.warm.len().min(u32::MAX as usize) as u32;
        let bytes = self.warm_memory();
        self.let_go(|_| true);
        Released { instances, bytes }
    }
    /// Whether the workers let go have ended (they do so on a thread of their own, let_go).
    pub fn releases_ended(&self) -> bool {
        self.performance.releasing.iter().all(|t| t.is_finished())
    }

    /// `Session::tendResidents`: once a second, the instances kept warm are serviced, one whose build was replaced on disk
    /// (no load can take it) let go, and as many as bring the system's memory back over the budget's `available` floor.
    pub(super) fn tend_residents(&mut self) {
        let now = Instant::now();
        if self.performance.warm.is_empty() || self.budget.residents_tended.is_some_and(|t| now < t + Duration::from_secs(1)) {
            return;
        }
        self.budget.residents_tended = Some(now);
        for host in self.performance.warm.iter().filter_map(|w| w.host.as_ref()) {
            host.service();
        }
        let stale: Vec<bool> = self.performance.warm.iter().map(|w| self.replaced(w)).collect();
        let mut stale = stale.into_iter();
        self.let_go(|_| stale.next().unwrap_or(false));
        let floor = self.budget.budget.available;
        if floor == 0 || self.performance.warm.is_empty() {
            return;
        }
        let have = Self::system_available();
        if have == 0 || have >= floor {
            return;
        }
        let freed = self.let_go_residents(floor - have, &BTreeSet::new());
        if freed != 0 {
            eprintln!("oscairn: memory short ({} MiB available): let go of {} MiB of instances kept warm", have >> 20, freed >> 20);
            self.budget.residents_tended = Some(now + Duration::from_secs(2)); // their workers' memory comes back as they end: not let go of twice
        }
    }

    fn resolve_measurements_file(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(ref p) = self.budget.measurements_path {
            return Some(p.clone());
        }
        measurements_file()
    }

    #[cfg(test)]
    pub(crate) fn set_measurements_path(&mut self, path: PathBuf) {
        self.budget.measurements_path = Some(path);
    }

    /// `Session::loadMeasurements`.
    pub(super) fn load_measurements(&mut self) {
        if self.budget.measurements_loaded {
            return;
        }
        self.budget.measurements_loaded = true;
        let Some(path) = self.resolve_measurements_file() else { return };
        let Some(bytes) = read_bounded(&path, MAX_MEASUREMENTS_BYTES) else { return };
        let Some(doc) = json::parse(&bytes) else { return };
        let Some(ver) = json_number(Some(&doc), "version") else { return };
        let version = ver as i64;
        if ver.fract() != 0.0 || !matches!(version, 2..=MEASUREMENTS_VERSION) {
            return;
        }
        let memory_only = version != MEASUREMENTS_VERSION && version != 5;
        let keep_memory = version == MEASUREMENTS_VERSION;
        if let Some(Value::Object(plugins)) = doc.member("plugins") {
            for (key, val) in plugins {
                let num = |k: &str| json_number(Some(val), k).unwrap_or(0.0);
                let (cpu, rest, voice, voices, memory) = (num("cpu"), num("rest"), num("voice"), num("voices"), num("memory"));
                let (samples, declared, contexts, per_context, held, day) =
                    (num("samples"), num("declared"), num("contexts"), num("perContext"), num("sounds"), num("day"));
                if !memory.is_finite() || !(0.0..=MAX_MEMORY_VALUE).contains(&memory) {
                    continue;
                }
                let shares = if contexts.is_finite() && (0.0..=32.0).contains(&contexts) { contexts as u32 } else { 0 };
                let said = if declared.is_finite() && (0.0..=MAX_MEMORY_VALUE).contains(&declared) { declared as u64 } else { 0 };
                let kept = if keep_memory { memory as u64 } else { 0 };
                let holds = if kept == 0 {
                    0
                } else if held.is_finite() && (1.0..=32.0).contains(&held) {
                    held as u32
                } else {
                    1
                };
                let added = if keep_memory && per_context.is_finite() && (0.0..=MAX_MEMORY_VALUE).contains(&per_context) {
                    per_context as u64
                } else {
                    0
                };
                let possible = !memory_only
                    && cpu.is_finite()
                    && (0.0..=1.0).contains(&cpu)
                    && rest.is_finite()
                    && (0.0..=1.0).contains(&rest)
                    && voice.is_finite()
                    && (0.0..=1.0).contains(&voice)
                    && voices.is_finite()
                    && (0.0..=4096.0).contains(&voices);
                let when = if day.is_finite() && (0.0..1e6).contains(&day) { day as u32 } else { 0 };
                let entry = if possible {
                    Measurement {
                        cpu,
                        rest,
                        voice,
                        voices: voices as u32,
                        memory: kept,
                        samples: samples.clamp(0.0, 1e9) as u32,
                        declared: said,
                        contexts: shares,
                        per_context: added,
                        sounds: holds,
                        day: when,
                        earlier: false,
                    }
                } else {
                    Measurement { memory: kept, declared: said, contexts: shares, per_context: added, sounds: holds, ..Measurement::default() }
                };
                if possible {
                    oscairn_engine_core::set_plugin_cost(key.split('@').next().unwrap_or_default(), cpu); // RFC 0045, before its instances play: as last measured here
                }
                self.budget.measured.insert(key.clone(), entry);
            }
        }
        if let Some(Value::Object(states)) = doc.member("states") {
            for (state, val) in states {
                if let Value::String(key) = val {
                    self.budget.states.insert(state.clone(), key.clone());
                }
            }
        }
    }

    /// `Session::saveMeasurementsNow`: the figures to the data folder now, not at the next 30 seconds or the end.
    pub fn save_measurements_now(&mut self) {
        self.budget.measurements_changed = true;
        self.save_measurements();
    }

    /// `Session::saveMeasurements`.
    pub(super) fn save_measurements(&mut self) {
        if !self.budget.measurements_changed {
            return;
        }
        let mut text = format!(r#"{{"version":{MEASUREMENTS_VERSION},"plugins":{{"#);
        let mut first = true;
        for (key, m) in &self.budget.measured {
            if !first {
                text.push(',');
            }
            first = false;
            text.push_str(&json::quote(key));
            text.push(':');
            text.push_str(&format!(
                r#"{{"cpu":{},"rest":{},"voice":{},"voices":{},"memory":{},"samples":{},"declared":{},"contexts":{},"perContext":{},"sounds":{},"day":{}}}"#,
                format_g6(m.cpu),
                format_g6(m.rest),
                format_g6(m.voice),
                m.voices,
                m.memory,
                m.samples,
                m.declared,
                m.contexts,
                m.per_context,
                m.sounds,
                m.day
            ));
        }
        text.push_str(r#"},"states":{"#);
        first = true;
        for (state, key) in &self.budget.states {
            if !self.budget.measured.contains_key(key) {
                continue;
            }
            if !first {
                text.push(',');
            }
            first = false;
            text.push_str(&json::quote(state));
            text.push(':');
            text.push_str(&json::quote(key));
        }
        text.push_str("}}\n");
        if let Some(path) = self.resolve_measurements_file() {
            if files::write_atomically(&path, &text).is_ok() {
                self.budget.measurements_changed = false;
            }
        }
        self.budget.measurements_saved = Some(Instant::now());
    }

    /// `Session::forgetMeasurements`.
    pub fn forget_measurements(&mut self) {
        self.load_measurements();
        for m in self.budget.measured.values_mut() {
            *m = Measurement { memory: m.memory, declared: m.declared, ..Measurement::default() };
        }
        self.budget.learning.clear();
        for &node in self.nodes.keys() {
            self.graph.seed_note_cost(node, 0.0, 0.0);
        }
        self.budget.measurements_changed = true;
        self.save_measurements();
    }

    /// `Session::pluginKey` in the graph being read.
    fn plugin_key_in(&self, graph: &Graph, node: u32) -> Option<String> {
        let host = graph.node(node).map(|n| &n.host)?;
        let (id, version, path) = host.descriptor(|d| {
            (
                d.id.to_string_lossy().into_owned(),
                d.version.to_string_lossy().into_owned(),
                d.path.to_string_lossy().into_owned(),
            )
        });
        let declared = host.declared_memory().map(|m| m.shared_bytes.saturating_add(m.context_bytes).saturating_add(m.asset_bytes));
        let mut key = format!("{id}@{version}");
        let digest = self.build_digest(&path, false);
        if !digest.is_empty() {
            key.push(' ');
            key.push_str(&digest);
        }
        if let Some(d) = declared {
            key.push('#');
            key.push_str(&d.to_string());
        }
        Some(key)
    }

    fn plugin_key(&self, node: u32) -> Option<String> {
        self.plugin_key_in(&self.graph, node)
    }

    /// `Session::measurementFor`.
    pub(crate) fn measurement_for(&self, key: &str) -> Option<Measurement> {
        if let Some(exact) = self.budget.measured.get(key) {
            return Some(exact.clone());
        }
        let mut merged: Option<Measurement> = None;
        let (mut cpu, mut rest, mut voice, mut voices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        if !key.contains('#') {
            for (k, x) in self.budget.measured.range(key.to_owned()..) {
                let Some(suffix) = k.strip_prefix(key) else { break };
                let next = suffix.as_bytes().first().copied().unwrap_or(0);
                if next != b'#' && (next != b' ' || key.contains(' ')) {
                    continue;
                }
                if x.cpu > 0.0 || x.rest > 0.0 || x.voice > 0.0 {
                    cpu.push(x.cpu);
                    rest.push(x.rest);
                    voice.push(x.voice);
                    voices.push(f64::from(x.voices));
                }
                merged = match merged {
                    None => Some(x.clone()),
                    Some(m) => {
                        let contexts = if x.contexts != 0 && (m.contexts == 0 || x.contexts < m.contexts) { x.contexts } else { m.contexts };
                        let sounds = if x.sounds != 0 && (m.sounds == 0 || x.sounds < m.sounds) { x.sounds } else { m.sounds };
                        Some(Measurement {
                            cpu: 0.0,
                            rest: 0.0,
                            voice: 0.0,
                            voices: 0,
                            memory: m.memory.max(x.memory),
                            samples: m.samples.max(x.samples),
                            declared: m.declared.max(x.declared),
                            contexts,
                            per_context: m.per_context.max(x.per_context),
                            sounds,
                            day: m.day.max(x.day),
                            earlier: false,
                        })
                    }
                };
            }
            if let Some(m) = merged.as_mut() {
                m.cpu = median_lower(cpu);
                m.rest = median_lower(rest);
                m.voice = median_lower(voice);
                m.voices = median_lower(voices) as u32;
            }
        }
        if merged.is_some() || !key.contains('@') {
            return merged;
        }
        let id = id_of(key);
        let mine = version_of(key);
        let mut best = String::new();
        for k in self.budget.measured.range(id.clone()..).map(|(k, _)| k) {
            if !k.starts_with(&id) {
                break;
            }
            let v = version_of(k);
            if older(v, mine) && (best.is_empty() || older(&best, v)) {
                best = v.to_owned();
            }
        }
        if best.is_empty() {
            return None;
        }
        let mut older_m = self.measurement_for(&format!("{id}{best}"))?;
        older_m.earlier = true;
        Some(older_m)
    }

    /// `Session::costOf`.
    pub(crate) fn cost_of(&self, key: &str, name: &str, plugin: &str, limit: u32, path: &str) -> Cost {
        let Some(m) = self.measurement_for(key) else {
            return declared_cost(key, name, plugin, path, 0);
        };
        if m.cpu <= 0.0 && m.rest <= 0.0 && m.voice <= 0.0 {
            let guess = declared_cost(key, name, plugin, path, m.declared);
            return Cost {
                name: name.to_owned(),
                plugin: plugin.to_owned(),
                cpu: guess.cpu,
                memory: if m.memory != 0 { m.memory } else { guess.memory },
                measured: m.memory != 0,
                part: String::new(),
                certain: true,
                rest: guess.rest,
                earlier: m.earlier,
            };
        }
        let mut busiest = m.cpu;
        let today = today_days();
        if m.day != 0 && today > m.day.saturating_add(7) {
            let floor = m.rest + m.voice * f64::from(m.voices);
            busiest = floor.max(m.cpu * (-(f64::from(today - m.day)) / 7.0).exp2());
        }
        let cpu = if limit != 0 && m.voice > 0.0 { m.rest + m.voice * f64::from(limit) } else { busiest };
        let memory = if m.memory != 0 { m.memory } else { declared_cost(key, name, plugin, path, m.declared).memory };
        Cost {
            name: name.to_owned(),
            plugin: plugin.to_owned(),
            cpu,
            memory,
            measured: true,
            part: String::new(),
            certain: m.samples >= CERTAIN_BLOCKS,
            rest: if m.rest > 0.0 { m.rest.min(cpu) } else { cpu },
            earlier: m.earlier,
        }
    }

    /// `Session::nodeCost` in the graph being read.
    fn node_cost_in(&self, graph: &Graph, node: u32, name: &str, limit: u32) -> Cost {
        let Some(host) = graph.node(node).map(|n| &n.host) else {
            return Cost { name: name.to_owned(), ..Cost::default() };
        };
        let (id, path) = host.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned()));
        let key = self.plugin_key_in(graph, node).unwrap_or_default();
        let mut c = self.cost_of(&key, name, &id, limit, &path);
        let declared = host.declared_memory();
        if let Some(context) = host.context().filter(|context| !context.leads()) {
            let lower = 1u32.checked_shl(u32::from(context.channel)).map_or(u32::MAX, |bit| bit - 1);
            let rank = (context.engine.channels.load(std::sync::atomic::Ordering::Relaxed) & lower).count_ones();
            let measured = self.measurement_for(&key);
            let declared_total = declared
                .map(|d| d.shared_bytes.saturating_add(d.context_bytes).saturating_add(d.asset_bytes))
                .or_else(|| measured.as_ref().map(|m| m.declared))
                .unwrap_or(0);
            if let Some(memory) = further_part(measured.as_ref(), rank, declared_total) {
                c.memory = memory;
            }
            return c;
        }
        let resources = if declared.is_none() { host.effect_resources() } else { None };
        if graph.effect_source(node, &[]) != node {
            if let Some(d) = declared {
                c.memory = d.context_bytes.saturating_add(d.asset_bytes);
            } else if let Some(r) = resources {
                c.memory = r.context_bytes;
            }
            return c;
        }
        let own = if let Some(d) = declared {
            d.shared_bytes.saturating_add(d.context_bytes).saturating_add(d.asset_bytes)
        } else if let Some(r) = resources {
            r.shared_bytes.saturating_add(r.context_bytes)
        } else {
            0
        };
        if declared.is_some() || resources.is_some() {
            c.memory = if c.measured { c.memory.max(own) } else { own };
        }
        c
    }

    pub(in crate::session) fn node_cost(&self, node: u32, name: &str, limit: u32) -> Cost {
        self.node_cost_in(&self.graph, node, name, limit)
    }

    /// `Session::ringingCost`.
    fn ringing_cost(&self, node: u32, name: &str) -> Cost {
        let mut c = self.node_cost(node, name, 0);
        let Some(host) = self.graph.node(node).map(|n| &n.host) else { return c };
        if host.note_input_ports() == 0 {
            return c;
        }
        let voices = self.graph.sounding(node);
        if voices == u32::MAX {
            return c;
        }
        if voices == 0 {
            if c.rest > 0.0 {
                c.cpu = c.rest.min(c.cpu);
            }
            return c;
        }
        if let Some(m) = self.plugin_key(node).and_then(|k| self.measurement_for(&k)) {
            if m.voice > 0.0 {
                let base = if c.rest > 0.0 { c.rest.min(c.cpu) } else { 0.0 };
                c.cpu = c.cpu.min(base + m.voice * f64::from(voices));
            }
        }
        c
    }

    /// `Session::noteLimit`.
    fn note_limit(&self, node: u32) -> u32 {
        for p in &self.parts {
            if self.nodes_of(p.id).is_ok_and(|ns| ns.contains(&node)) {
                return u32::from(p.input.max_notes);
            }
        }
        0
    }

    /// The voices sounding through a node, whether it is silent, and the sounds on its instance. A shared instance is measured
    /// once, by its first context, for all its parts' (the outgoing Performance's on it too, which it renders).
    fn sounding_on(&self, node: u32, host: &oscairn_engine_core::graph::Host, quiet: u64) -> (u32, bool, u32) {
        let (own, silent) = (self.graph.sounding(node), self.graph.silent(node, quiet));
        let Some(context) = host.context() else { return (own, silent, 1) };
        let (mut voices, mut silent) = (0u32, silent);
        for &n in self.nodes.keys().chain(&self.performance.leaving) {
            if self.graph.node(n).and_then(|x| x.host.context()).is_some_and(|c| std::sync::Arc::ptr_eq(&c.engine, &context.engine)) {
                voices = voices.saturating_add(self.graph.sounding(n)); // u32::MAX, not counted yet, stays so
                silent = silent && self.graph.silent(n, quiet);
            }
        }
        (voices, silent, context.engine.channels.load(std::sync::atomic::Ordering::Relaxed).count_ones().max(1))
    }

    /// `Session::measure`: never throws out of `service()`.
    pub(super) fn measure(&mut self) {
        if self.budget.budget.cpu <= 0.0 {
            return;
        }
        let frames = self.shared.block_frames.load(std::sync::atomic::Ordering::Relaxed);
        if frames == 0 {
            return;
        }
        let block_us = f64::from(frames) / self.rate * 1e6;
        self.budget.measure_ticks = self.budget.measure_ticks.saturating_add(1);
        let memory_now = self.budget.measure_ticks.is_multiple_of(200);
        let quiet_frames = (QUIET_SECONDS * self.rate) as u64;
        let today = today_days();
        let rate = self.rate;
        // The plugins whose memory this tick has read: every instance of a plugin counts at its one figure, so that is the most
        // any of them holds now.
        let mut memory_read = BTreeSet::new();
        let nodes: Vec<u32> = self.nodes.keys().copied().collect();
        for node in nodes {
            let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            if !host.failure().is_empty() {
                self.budget.learning.remove(&node); // a failed plugin, or a stand-in for one not here, costs nothing to learn from
                continue;
            }
            let Some(key) = self.plugin_key(node) else { continue };
            let stats = host.statistics();
            let (voices, silent, sounds) = self.sounding_on(node, &host, quiet_frames);
            let sample = SampleInput {
                total_blocks: stats.blocks,
                total_cpu_us: stats.cpu_microseconds,
                restarts: stats.restarts,
                deadline_misses: stats.deadline_misses,
                voices,
                silent,
                sounds,
            };
            let (rest, voice, voices, cpu) = {
                let m = self.budget.measured.entry(key.clone()).or_default();
                let learning = self.budget.learning.entry(node).or_default();
                if record_sample(m, learning, sample, rate, frames, today) {
                    self.budget.measurements_changed = true;
                }
                (m.rest, m.voice, m.voices, m.cpu)
            };
            oscairn_engine_core::set_plugin_cost(&host.descriptor(|d| d.id.to_string_lossy().into_owned()), cpu); // RFC 0045: where its next instances go among the plugin hosts
            if voices != 0 {
                self.graph.seed_note_cost(node, rest * block_us, voice * block_us);
            } else if host.note_input_ports() == 0 && cpu > 0.0 {
                self.graph.seed_note_cost(node, cpu * block_us, -1.0);
            }
            if memory_now {
                if let Some(state) = self.budget.state_of.get(&node).filter(|s| !s.is_empty()).cloned() {
                    if self.budget.states.get(&state).map(String::as_str) != Some(key.as_str()) {
                        self.budget.states.insert(state, key.clone());
                        self.budget.measurements_changed = true;
                    }
                }
            }
            // From its own instance, not an effect context, whose share is its context's.
            if let Some(d) = host.declared_memory().filter(|_| self.graph.effect_source(node, &[]) == node) {
                let total = d.shared_bytes.saturating_add(d.context_bytes).saturating_add(d.asset_bytes);
                let m = self.budget.measured.entry(key.clone()).or_default();
                if total != m.declared {
                    m.declared = total;
                    self.budget.measurements_changed = true;
                }
            }
            if !memory_now {
                continue;
            }
            // A shared instance's sounds are asked of its worker once, by its lead node, with its memory: not each tick for
            // each part (RFC 0045). The worker may have died since the failure was read: its supervisor's to handle.
            let mut holds = 1;
            if let Some(context) = host.context() {
                let engine = &context.engine;
                let Some(held) = context.leads().then(|| engine.host.try_sound_contexts().ok()).flatten() else { continue };
                let held = held.len() as u32;
                let carries = engine.room_beside(held) + engine.buses.load(std::sync::atomic::Ordering::Relaxed).count_ones();
                let m = self.budget.measured.entry(key.clone()).or_default();
                if carries != m.contexts {
                    m.contexts = carries;
                    self.budget.measurements_changed = true;
                }
                holds = held.max(1);
            }
            let mut bytes = host.resident_bytes();
            if bytes == 0 && host.context().is_none() {
                bytes = self.budget.loaded_bytes.get(&node).copied().unwrap_or(0); // in the engine's process
            }
            if bytes != 0 {
                let again = !memory_read.insert(key.clone());
                let m = self.budget.measured.entry(key).or_default();
                self.budget.measurements_changed |= record_memory(m, bytes, holds, again, host.context().is_some());
            }
        }
        let live: BTreeSet<u32> = self.nodes.keys().copied().collect();
        self.budget.learning.retain(|n, _| live.contains(n));
        if self.budget.measurements_changed && self.budget.measurements_saved.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
            self.save_measurements();
        }
    }

    /// `Session::estimateOf`.
    pub(crate) fn estimate_of(&self, plugins: Vec<Cost>, playing: &[Cost], feeds: &Feeds, playing_feeds: &Feeds) -> Estimate {
        let mut e = Estimate { plugins, budget: self.budget.budget, cores: usable_audio_cores(), ..Estimate::default() };
        let mut chains: BTreeMap<String, f64> = BTreeMap::new();
        let mut alone = 0.0f64;
        for c in &e.plugins {
            e.cpu += c.cpu;
            e.memory = e.memory.saturating_add(c.memory);
            if c.part.is_empty() {
                alone = alone.max(c.cpu);
            } else {
                *chains.entry(c.part.clone()).or_insert(0.0) += c.cpu;
            }
        }
        e.longest = longest_of(&chains, alone, feeds);
        if self.budget.budget.cpu <= 0.0 {
            return e;
        }
        let mut cpu = e.cpu;
        let mut memory = e.memory;
        let mut ringing: BTreeMap<String, f64> = BTreeMap::new();
        let mut ringing_alone = 0.0f64;
        for c in playing {
            cpu += c.cpu;
            memory = memory.saturating_add(c.memory);
            if c.part.is_empty() {
                ringing_alone = ringing_alone.max(c.cpu);
            } else {
                *ringing.entry(c.part.clone()).or_insert(0.0) += c.cpu;
            }
        }
        let ceiling = self.memory_ceiling();
        e.budget.memory = ceiling;
        let recording = self.recording.recorder.committed_bytes();
        let memory_fits = ceiling == 0 || e.memory.saturating_add(recording) <= ceiling;
        let budget_cpu = self.budget.budget.cpu;
        let cpu_fits = e.cpu <= budget_cpu * f64::from(e.cores) && e.longest <= budget_cpu;

        if !cpu_fits && e.plugins.iter().any(|c| c.measured && !c.certain) {
            let (mut total, mut longest) = (0.0, 0.0f64);
            let mut quartered: BTreeMap<String, f64> = BTreeMap::new();
            for c in &e.plugins {
                let x = if c.measured && !c.certain { c.cpu / 4.0 } else { c.cpu };
                total += x;
                if c.part.is_empty() {
                    longest = longest.max(x);
                } else {
                    *quartered.entry(c.part.clone()).or_insert(0.0) += x;
                }
            }
            e.uncertain = memory_fits && total <= budget_cpu * f64::from(e.cores) && longest_of(&quartered, longest, feeds) <= budget_cpu;
        }

        let guessed = |c: &Cost| !c.measured && !c.certain;
        if memory_fits && !cpu_fits && !e.uncertain && e.plugins.iter().any(guessed) {
            let (mut total, mut longest) = (0.0, 0.0f64);
            let mut known: BTreeMap<String, f64> = BTreeMap::new();
            for c in &e.plugins {
                if guessed(c) {
                    continue;
                }
                let x = if !c.certain { c.cpu / 4.0 } else { c.cpu };
                total += x;
                if c.part.is_empty() {
                    longest = longest.max(x);
                } else {
                    *known.entry(c.part.clone()).or_insert(0.0) += x;
                }
            }
            e.uncertain = total <= budget_cpu * f64::from(e.cores) && longest_of(&known, longest, feeds) <= budget_cpu;
        }

        if memory_fits && !cpu_fits && !e.uncertain {
            let (mut total, mut longest) = (0.0, 0.0f64);
            let mut resting: BTreeMap<String, f64> = BTreeMap::new();
            for c in &e.plugins {
                total += c.rest;
                if c.part.is_empty() {
                    longest = longest.max(c.rest);
                } else {
                    *resting.entry(c.part.clone()).or_insert(0.0) += c.rest;
                }
            }
            e.uncertain = total <= budget_cpu * f64::from(e.cores) && longest_of(&resting, longest, feeds) <= budget_cpu;
        }

        e.fits = (memory_fits && cpu_fits) || e.uncertain;
        let memory_both = ceiling == 0 || memory.saturating_add(recording) <= ceiling;
        let cpu_both = cpu <= budget_cpu * f64::from(e.cores) && e.longest.max(longest_of(&ringing, ringing_alone, playing_feeds)) <= budget_cpu;
        e.seamless = e.fits && cpu_both && memory_both;
        e.fades = e.fits && !cpu_both && memory_both;
        e.plugins.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        e
    }

    /// `Session::tooMuch`.
    pub fn too_much(&self, e: &Estimate) -> String {
        let budget_cpu = self.budget.budget.cpu;
        let mut why = if e.longest > budget_cpu {
            format!(
                "needs {} of the audio time where this device allows {} in one block, for its costliest part, one plugin after another",
                percent(e.longest),
                percent(budget_cpu)
            )
        } else {
            format!(
                "needs {} of the audio time where this device allows {} on each of {} cores",
                percent(e.cpu),
                percent(budget_cpu),
                e.cores
            )
        };
        let ceiling = self.memory_ceiling();
        let recording = self.recording.recorder.committed_bytes();
        let cpu_fits = e.cpu <= budget_cpu * f64::from(e.cores) && e.longest <= budget_cpu;
        let memory_over = ceiling != 0 && e.memory.saturating_add(recording) > ceiling;
        let guess: u64 = e.plugins.iter().filter(|c| !c.measured && !c.certain).map(|c| c.memory).sum();
        if cpu_fits && memory_over {
            why.clear();
        }
        if memory_over {
            why.push_str(if why.is_empty() { "needs " } else { ", and " });
            why.push_str(&format!("{} MiB of memory where it allows {} MiB", e.memory.saturating_add(recording) >> 20, ceiling >> 20));
            if recording != 0 {
                why.push_str(&format!(" ({} MiB of it recording's, the capture buffer's among them)", recording >> 20));
            }
            if guess != 0 {
                why.push_str(&format!(" ({} MiB of it a guess for plugins not yet measured)", guess >> 20));
            }
            let closable = if self.memory_classes() { self.evictable() } else { Vec::new() };
            let mut freed = 0u64;
            let mut names = String::new();
            for a in closable {
                if ceiling.saturating_add(freed) < e.memory.saturating_add(recording) {
                    freed = freed.saturating_add(a.reserve);
                    if !names.is_empty() {
                        names.push_str(" and ");
                    }
                    names.push_str(&format!("{} ({} MiB)", a.app, a.reserve >> 20));
                }
            }
            if !names.is_empty() && ceiling.saturating_add(freed) >= e.memory.saturating_add(recording) {
                why.push_str(&format!("; closing {names} would free enough"));
            }
        }
        let mut most = String::new();
        for (i, c) in e.plugins.iter().take(3).enumerate() {
            if i != 0 {
                most.push_str(", ");
            }
            let label = if c.name.is_empty() { &c.plugin } else { &c.name };
            let unmeasured = if c.measured { "" } else { " (not yet measured)" };
            most.push_str(&format!("{label} {}{unmeasured}", percent(c.cpu)));
        }
        if most.is_empty() {
            why
        } else {
            format!("{why}; most: {most}")
        }
    }

    pub(crate) fn shares_parts() -> bool {
        matches!(std::env::var("OSCAIRN_SHARING").as_deref(), Ok("memory" | "balanced"))
    }

    fn memory_fits_with_recording(ceiling: u64, memory: u64, recording: u64) -> bool {
        ceiling == 0 || memory.saturating_add(recording) <= ceiling
    }

    fn keep_apart(apart_share: bool, apart_fits: bool, shared_fits: bool, cpu: f64, directory_empty: bool) -> bool {
        apart_share || directory_empty || cpu <= 0.0 || apart_fits || !shared_fits
    }

    fn memory_fits(&self, e: &Estimate) -> bool {
        Self::memory_fits_with_recording(self.memory_ceiling(), e.memory, self.recording.recorder.committed_bytes())
    }

    /// Short of memory, and the outgoing Performance's silent plugins alone (the steps' first stage) do not make it fit: an
    /// app goes before any sounding note is cut.
    fn app_switch_tight(&self, s: &Sharing) -> bool {
        let e = &s.estimate;
        !self.memory_fits(e) || (e.fits && !e.seamless && !e.fades && (!s.steps.fits || s.steps.sounding_cut))
    }

    /// `Session::makeRoomFromApps`: plan app evictions before refusing a switch.
    /// The running list is restored until the whole plan is known to fit.
    pub(in crate::session) fn make_room_from_apps(&mut self, directory: &str, shares: &mut Sharing) -> Result<(), String> {
        if !self.memory_classes() || !self.app_switch_tight(shares) {
            return Ok(());
        }
        let mut planned = shares.clone();
        let drop = self.evictable();
        let recording = self.recording.recorder.committed_bytes();
        let mut room = self.memory_ceiling();
        for app in &drop {
            room = room.saturating_add(app.reserve);
        }
        if planned.estimate.memory.saturating_add(recording) > room {
            let mut kept = String::new();
            for app in &self.budget.running {
                if app.locked || !app.reason.is_empty() {
                    if !kept.is_empty() {
                        kept.push_str(", ");
                    }
                    let why = if app.locked { "locked".to_owned() } else { app.reason.clone() };
                    kept.push_str(&format!("{} ({}, {} MiB)", app.app, why, app.reserve >> 20));
                }
            }
            if !kept.is_empty() {
                return Err(format!(
                    "Performance: this Performance was not opened and the last one stays: it needs {} MiB of memory, and {} hold what it would need, with the last Performance gone too",
                    planned.estimate.memory.saturating_add(recording) >> 20,
                    kept
                ));
            }
            return Ok(());
        }
        self.performance.app_notices.clear();
        let before = self.budget.running.clone();
        let mut go = Vec::new();
        let planning = (|| -> Result<(), String> {
            for app in drop {
                if !self.app_switch_tight(&planned) {
                    break;
                }
                self.budget.running.retain(|a| a.app != app.app);
                go.push(app.app.clone());
                planned = self.sharing(directory, !self.performance.keep_instances)?;
            }
            Ok(())
        })();
        self.budget.running = before;
        planning?;
        if go.is_empty() || !planned.estimate.fits {
            return Ok(());
        }
        let mut let_go = String::new();
        let mut recent = self.budget.recent.clone(); // let go for room, not closed by the player: they stay listed, marked
        for r in &mut recent {
            r.let_go |= go.contains(&r.app);
        }
        for app in go {
            self.let_go_app(&app, false)?;
            if !let_go.is_empty() {
                let_go.push_str(", ");
            }
            let_go.push_str(&app);
        }
        self.budget.recent = recent;
        self.performance.app_notices.push(format!("{let_go} let go to make room for this Performance"));
        *shares = planned;
        self.wait_for_app_exit(shares.estimate.memory.saturating_add(recording));
        Ok(())
    }

    /// `Session::waitForAppExit`, bounded as in budget.cpp.
    fn wait_for_app_exit(&mut self, need: u64) {
        self.wait_for_app_exit_with(need, Self::system_available);
    }

    /// The sampler is injectable so the final wait state can be tested deterministically.
    fn wait_for_app_exit_with(&mut self, need: u64, mut available: impl FnMut() -> u64) {
        if self.budget.ending.is_empty() || self.budget.budget.available == 0 {
            return;
        }
        let floor = self.budget.budget.available.saturating_add(need);
        let mut low = || {
            let have = available();
            have != 0 && have < floor
        };
        if !low() {
            return;
        }
        let began = Instant::now();
        while low() && began.elapsed() < Duration::from_secs(7) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let ms = began.elapsed().as_millis();
        self.performance.app_notices.push(format!(
            "this Performance waited {ms} ms for the apps let go to end: the device's free memory would have gone below its floor with them still there{}",
            if low() { ", and still was when the wait ended" } else { "" }
        ));
    }

    /// `Session::estimate` (via `sharing`).
    pub fn estimate(&mut self, directory: &str) -> Result<Estimate, String> {
        Ok(self.sharing(directory, false)?.estimate)
    }

    /// `Session::sharing`: the parts of one plugin apart (RFC 0045), or on shared instances where only so they fit the memory:
    /// a Performance must load. With `steps`, what a switch to it gives up of the outgoing one.
    pub(in crate::session) fn sharing(&mut self, directory: &str, steps: bool) -> Result<Sharing, String> {
        let saved = if directory.is_empty() { None } else { Some(SavedItem::read(directory)?) };
        let newer = saved.as_ref().and_then(|s| self.with_newer(&s.folder, &s.doc, &mut Played::new()).ok().flatten()); // what opening it loads (#893)
        self.sharing_of(saved.as_ref(), newer.as_ref(), if steps { Look::Steps } else { Look::Beside })
    }

    /// Why a saved item does not fit this device's budget; empty when it does or no budget is set.
    pub(super) fn unfit_item(&mut self, saved: &SavedItem, known: &mut Played) -> String {
        if self.budget.budget.cpu <= 0.0 {
            return String::new();
        }
        let newer = self.with_newer(&saved.folder, &saved.doc, known).ok().flatten(); // what opening it loads (#893)
        self.sharing_of(Some(saved), newer.as_ref(), Look::Alone).ok().filter(|s| !s.estimate.fits).map_or_else(String::new, |s| self.too_much(&s.estimate))
    }

    /// `newer` is the item's document with the versions that play it, where they are not the saved ones (`with_newer`).
    fn sharing_of(&mut self, saved: Option<&SavedItem>, newer: Option<&Value>, look: Look) -> Result<Sharing, String> {
        let share = Self::shares_parts();
        let (estimate, plan) = self.estimate_with(saved, newer, share, look)?;
        let apart = Sharing { estimate, share, notice: String::new(), steps: plan };
        if share || saved.is_none() || self.budget.budget.cpu <= 0.0 || self.memory_fits(&apart.estimate) {
            return Ok(apart);
        }
        let (estimate, steps) = self.estimate_with(saved, newer, true, look)?;
        if Self::keep_apart(share, false, self.memory_fits(&estimate), self.budget.budget.cpu, saved.is_none()) {
            return Ok(apart);
        }
        let notice = format!(
            "its parts of one plugin share an instance: each in an instance of its own it needs {} MiB of memory where this device allows {}, so stacked parts share one instance's voices",
            apart.estimate.memory.saturating_add(self.recording.recorder.committed_bytes()) >> 20,
            self.memory_ceiling() >> 20
        );
        Ok(Sharing { estimate, share: true, notice, steps })
    }

    /// Issue 330: it loads; the last one's held notes ring on only as far as they let it. First the nodes the last one plays
    /// nothing through go, then those sounding, the least missed first (an earlier change's tail, then by the notes held or
    /// pedaled through it, the larger in memory first among equals) with the nodes they alone keep busy, until it fits beside
    /// what is left (`seamless` with those nodes gone); none fitting, a cut, or for CPU alone (`fades`) a fade.
    fn give_up(&self, kept: BTreeSet<u32>, fades: bool, seamless: impl Fn(&BTreeSet<u32>) -> bool) -> Steps {
        let mut outgoing = self.outgoing();
        outgoing.retain(|n| self.graph.contains(*n) && !kept.contains(n));
        let quiet = (self.rate * 3.0) as u64;
        let sounding: BTreeSet<u32> = outgoing.iter().copied().filter(|&n| !self.graph.silent(n, quiet)).collect();
        let routes = self.graph.audio_routes().into_iter().map(|r| (r.from.0, r.to.0)).chain(self.graph.note_connections());
        let fed: BTreeSet<u32> = routes.filter(|(from, to)| from != to && sounding.contains(from) && sounding.contains(to)).map(|(_, to)| to).collect();
        let instrument = |n: u32| self.graph.node(n).is_some_and(|x| x.host.note_input_ports() != 0);
        // What may be given up on its own: an instrument, or a node no other sounding one plays into; the rest goes with what feeds it.
        let (mut order, fed): (Vec<u32>, Vec<u32>) = sounding.iter().partition(|&n| !fed.contains(n) || instrument(*n));
        let memory = |n: u32| std::cmp::Reverse(self.node_cost(n, "", 0).memory);
        order.sort_by_cached_key(|&n| {
            let voices = self.graph.sounding(n);
            (!self.performance.leaving.contains(&n), if voices == u32::MAX { 0 } else { voices }, memory(n))
        });
        let others: BTreeSet<u32> = kept.iter().copied().chain(fed).collect();
        // The silent ones, the largest first. Short of memory, they go only as many as it needs. Short of CPU alone, none goes:
        // they cost their rest, and stay to be kept warm.
        let playing = self.busy_nodes(&others);
        let mut silent: Vec<u32> = outgoing.iter().copied().filter(|n| !playing.contains(n)).collect();
        silent.sort_by_cached_key(|&n| memory(n));
        let mut steps = Steps { kept, memory: !fades, ..Steps::default() };
        let mut except = others;
        for i in 0..=order.len() {
            let busy = self.busy_nodes(&except);
            let idle: Vec<u32> = outgoing.iter().copied().filter(|n| !busy.contains(n)).collect();
            // Nothing left to ring out once some were given up: a cut. Nothing sounding at all: no cut, the silent go as memory needs.
            if idle.len() == outgoing.len() && i != 0 {
                break;
            }
            let lost: BTreeSet<u32> = idle.into_iter().filter(|n| !silent.contains(n)).collect();
            let mut gone: BTreeSet<u32> = steps.kept.union(&lost).copied().collect();
            let mut released = lost;
            if fades {
                gone.extend(&silent);
                steps.fits = seamless(&gone);
            } else {
                steps.fits = seamless(&gone);
                for &n in &silent {
                    if steps.fits {
                        break;
                    }
                    gone.insert(n);
                    released.insert(n);
                    steps.fits = seamless(&gone);
                }
            }
            if steps.fits {
                steps.released = released;
                steps.sounding_cut = i != 0;
                return steps;
            }
            except.extend(order.get(i));
        }
        steps.sounding_cut = true;
        steps
    }

    fn estimate_with(&mut self, saved: Option<&SavedItem>, newer: Option<&Value>, share: bool, look: Look) -> Result<(Estimate, Steps), String> {
        if self.budget.budget.cpu > 0.0 {
            self.load_measurements();
        }
        let mut open = Vec::new();
        let mut ringing = Vec::new();
        let mut playing = Vec::new();
        let mut playing_nodes = Vec::new(); // playing's, each its node
        for (&node, name) in self.nodes.iter().filter(|_| look != Look::Alone) {
            let mut oc = self.node_cost(node, name, self.note_limit(node));
            let mut pc = self.ringing_cost(node, name);
            for p in &self.parts {
                if self.nodes_of(p.id).is_ok_and(|ns| ns.contains(&node)) {
                    let label = format!("part {}", p.id);
                    oc.part = label.clone();
                    pc.part = label;
                    break;
                }
            }
            if self.rung_out.contains(&node) {
                oc.cpu = 0.0;
                pc.cpu = 0.0;
            }
            open.push(oc);
            playing.push(pc);
            playing_nodes.push(node);
        }
        for &node in self.performance.leaving.iter().filter(|_| look != Look::Alone) {
            if self.graph.node(node).is_some() {
                let rc = self.ringing_cost(node, "");
                ringing.push(rc.clone());
                playing.push(rc);
                playing_nodes.push(node);
            }
        }
        let mut feeds: Feeds = BTreeMap::new();
        for p in &self.parts {
            let f = feeds.entry(format!("part {}", p.id)).or_default();
            if p.output != 0 && self.parts.iter().any(|b| b.id == p.output) {
                f.push(format!("part {}", p.output));
            }
            for w in &self.wires {
                if w.part == p.id && w.send != 0 && w.level > 0.0 {
                    f.push(format!("part {}", w.send));
                }
            }
        }
        let Some(saved) = saved else {
            return Ok((self.estimate_of(open, &ringing, &feeds, &Feeds::new()), Steps::default()));
        };
        let doc = newer.unwrap_or(&saved.doc);
        let nodes = nodes_of(doc);
        let mut limits: BTreeMap<String, u32> = BTreeMap::new();
        let mut part_of: BTreeMap<String, String> = BTreeMap::new();
        let mut its: Feeds = BTreeMap::new();
        if let Some(Value::Array(parts)) = doc.member("parts") {
            for p in parts {
                let max_notes = json_num_or_zero(p.member("input").and_then(|i| i.member("maxNotes"))).max(0.0) as u32;
                let part_id = json_num_or_zero(p.member("id")).max(0.0) as u64;
                let part_label = format!("part {part_id}");
                let f = its.entry(part_label.clone()).or_default();
                let bus = json_num_or_zero(p.member("bus")).max(0.0) as u64;
                if bus != 0 {
                    f.push(format!("part {bus}"));
                }
                if let Some(Value::Array(sends)) = p.member("sends") {
                    for s in sends {
                        if json_num_or_zero(s.member("level")) > 0.0 {
                            let sbus = json_num_or_zero(s.member("bus")).max(0.0) as u64;
                            f.push(format!("part {sbus}"));
                        }
                    }
                }
                let mut record_chain = |c: Option<&Value>| {
                    if let Some(Value::Array(items)) = c {
                        for k in items {
                            let ks = json_str(Some(k)).to_owned();
                            limits.insert(ks.clone(), max_notes);
                            part_of.insert(ks, part_label.clone());
                        }
                    }
                };
                record_chain(p.member("chain"));
                if let Some(Value::Array(splits)) = p.member("splits") {
                    for s in splits {
                        if let Some(Value::Array(lanes)) = s.member("lanes") {
                            for l in lanes {
                                record_chain(l.member("chain"));
                            }
                        }
                    }
                }
            }
        }
        let mut engines: BTreeMap<String, u32> = BTreeMap::new();
        let mut definitions: BTreeMap<String, &Value> = BTreeMap::new();
        for e in nodes {
            *engines.entry(json_str(e.member("engine")).to_owned()).or_insert(0) += 1;
            definitions.insert(json_str(e.member("key")).to_owned(), e);
        }
        let mut off_main: BTreeSet<String> = BTreeSet::new();
        if let Some(Value::Array(wires)) = doc.member("wires") {
            for w in wires {
                if json_str(w.member("kind")) != "audio" {
                    continue;
                }
                let from = json_str(w.member("from"));
                let Some(def) = definitions.get(from) else { continue };
                let Some(Value::Array(outputs)) = def.member("outputs") else { continue };
                let from_port = json_num_or_zero(w.member("fromPort"));
                for o in outputs {
                    if json_num_or_zero(o.member("id")) == from_port {
                        let flags = json_num_or_zero(o.member("flags")).max(0.0) as u32;
                        if flags & CLAP_AUDIO_PORT_IS_MAIN == 0 {
                            off_main.insert(from.to_owned());
                        }
                    }
                }
            }
        }
        // Issue 330 (A): open nodes whose instance one of its nodes keeps as it is (holding, as read finds them): counted once,
        // on its side.
        let mut kept: BTreeSet<u32> = BTreeSet::new();
        let root = if look == Look::Alone { None } else { fs::canonicalize(&saved.folder).ok() };
        let kind_of = |e: &Value| ["id", "version", "pathHint"].map(|k| json_str(e.member("plugin").and_then(|p| p.member(k))).to_owned());
        let alone = |e: &Value| {
            let key = json_str(e.member("key"));
            json_str(e.member("engine")) == key && engines.get(key) == Some(&1) && matches!(e.member("sound"), None | Some(Value::Null))
        };
        let mut kinds: BTreeMap<[String; 3], u32> = BTreeMap::new(); // the nodes of each plugin that may form groups on their own (read's)
        for (key, e) in &definitions {
            if alone(e) && !off_main.contains(key) {
                *kinds.entry(kind_of(e)).or_insert(0) += 1;
            }
        }
        let mut formed: BTreeMap<String, u32> = BTreeMap::new();
        let mut further: BTreeMap<String, u32> = BTreeMap::new();
        let mut coming = Vec::new();
        for e in nodes {
            let plugin = e.member("plugin");
            let id = json_str(plugin.and_then(|p| p.member("id")));
            let version = json_str(plugin.and_then(|p| p.member("version")));
            let path_hint = json_str(plugin.and_then(|p| p.member("pathHint")));
            let key = json_str(e.member("key"));
            let name = json_str(e.member("name"));
            let digest = if !path_hint.is_empty() && Path::new(path_hint).exists() { self.build_digest(path_hint, false) } else { String::new() };
            let measured_key = if digest.is_empty() { format!("{id}@{version}") } else { format!("{id}@{version} {digest}") };
            let mut own = measured_key.clone();
            if let Some(mapped) = self.budget.states.get(saved.digest(key)) {
                if self.budget.measured.contains_key(mapped) {
                    let same_version = mapped.strip_prefix(&measured_key).and_then(|s| s.as_bytes().first().copied()).is_some_and(|b| b == b'#' || b == b' ');
                    let now = self.measurement_for(&measured_key);
                    let id_prefix = format!("{id}@");
                    if same_version || (now.is_some_and(|m| m.earlier) && id_of(mapped) == id_prefix && older(version_of(mapped), version)) {
                        own = mapped.clone();
                    }
                }
            }
            let limit = limits.get(key).copied().unwrap_or(0);
            let mut cost = self.cost_of(&own, name, id, limit, path_hint);
            if !own.starts_with(&measured_key) {
                cost.earlier = true;
            }
            if let Some(part) = part_of.get(key) {
                cost.part = part.clone();
            }
            let engine = json_str(e.member("engine"));
            let sound_null = matches!(e.member("sound"), None | Some(Value::Null));
            let seen = self.measurement_for(&measured_key);
            let mut shares = share && engine != key;
            let mut instance = engine.to_owned();
            if !shares && share && engines.get(engine).copied().unwrap_or(0) == 1 && !off_main.contains(key) && sound_null {
                if let Some(ref s) = seen {
                    if s.contexts > 1 {
                        let entry = formed.entry(measured_key.clone()).or_insert(0);
                        let n = *entry;
                        *entry = n.saturating_add(1);
                        shares = !n.is_multiple_of(s.contexts);
                        instance = format!("{measured_key}/{}", n / s.contexts);
                    }
                }
            }
            if shares {
                if let Some(ref s) = seen {
                    let entry = further.entry(instance).or_insert(0);
                    *entry = entry.saturating_add(1);
                    if let Some(x) = further_part(Some(s), *entry, s.declared) {
                        cost.memory = x;
                    }
                }
            } else if !share && engine != key && !sound_null {
                // Split as it opens: the engine's first instance holds this sound too until this node's own has it.
                if let Some(ref s) = seen {
                    let entry = further.entry(engine.to_owned()).or_insert(0);
                    *entry = entry.saturating_add(1);
                    cost.memory = cost.memory.saturating_add(further_part(Some(s), *entry, s.declared).unwrap_or(0));
                }
            }
            coming.push(cost);
            if let Some(n) = root.as_ref().filter(|_| alone(e)).and_then(|root| self.holding(root, key, id, version, &kept)) {
                let forms = share && !off_main.contains(key) && kinds.get(&kind_of(e)).is_some_and(|&n| n > 1);
                if !forms || self.graph.node(n).is_none_or(|x| SoundContext::bus_parameter(&x.host).is_none()) {
                    kept.insert(n); // else it forms a group of its kind (read's)
                }
            }
        }
        let kept = self.unfed(kept);
        // Beside the open Performance but the nodes in `gone`.
        let beside = |gone: &BTreeSet<u32>| {
            let left: Vec<Cost> = playing.iter().zip(&playing_nodes).filter(|(_, n)| !gone.contains(n)).map(|(c, _)| c.clone()).collect();
            self.estimate_of(coming.clone(), &left, &its, &feeds)
        };
        let e = beside(&kept);
        let steps = if look != Look::Steps || self.budget.budget.cpu <= 0.0 {
            Steps::default()
        } else if !e.fits || e.seamless {
            Steps { kept, ..Steps::default() }
        } else {
            self.give_up(kept, e.fades, |gone| beside(gone).seamless)
        };
        Ok((e, steps))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.budget.budget.cpu > 0.0 {
            self.save_measurements();
        }
        self.budget.pressure = None; // Session::~Session: armPressure(false)
        self.performance.releasing.drain(..).for_each(|t| drop(t.join())); // the workers let go have ended with the Session
        self.item_listing.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    fn test_session_at(rate: f64) -> Result<Session, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut s = Session::new(rate, 512)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        s.set_measurements_path(std::env::temp_dir().join(format!("oscairn-budget-test-{}-{n}.json", std::process::id())));
        Ok(s)
    }

    fn test_session() -> Result<Session, String> {
        test_session_at(48000.0)
    }

    #[test]
    fn measure_seeds_saved_note_costs() -> Result<(), String> {
        use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};
        use oscairn_engine_core::graph::Host;
        use std::ffi::CString;

        let direct = |id: &str, note_inputs: u32| -> Result<Host, String> {
            Ok(Host::direct(Instance::stand_in(StandInPlugin {
                descriptor: Descriptor {
                    id: CString::new(id).map_err(|e| e.to_string())?,
                    version: CString::new("1.0.0").map_err(|e| e.to_string())?,
                    ..Descriptor::default()
                },
                inputs: Vec::new(),
                outputs: Vec::new(),
                note_inputs,
                note_outputs: 0,
                parameters: Vec::new(),
                reason: String::new(), // a failed plugin is not measured
            })))
        };
        for rate in [44100.0, 48000.0, 96000.0] {
            let mut s = test_session_at(rate)?;
            let synth = s.graph.add_host(Arc::new(direct("org.test.synth", 1)?))?;
            let effect = s.graph.add_host(Arc::new(direct("org.test.effect", 0)?))?;
            s.nodes.insert(synth, "synth".into());
            s.nodes.insert(effect, "effect".into());
            let path = s.resolve_measurements_file().ok_or("no measurements path")?;
            std::fs::write(
                &path,
                r#"{"version":6,"plugins":{"org.test.synth@1.0.0":{"cpu":0.2,"rest":0.01,"voice":0.02,"voices":4,"memory":0,"samples":9000,"declared":0,"contexts":0,"perContext":0,"sounds":1,"day":0},"org.test.effect@1.0.0":{"cpu":0.2,"rest":0,"voice":0,"voices":0,"memory":0,"samples":9000,"declared":0,"contexts":0,"perContext":0,"sounds":1,"day":0}},"states":{}}"#,
            )
            .map_err(|e| e.to_string())?;
            s.set_budget(Budget { cpu: 0.75, ..Budget::default() })?;
            s.measure();
            assert_eq!(s.graph.seeded_note_cost(synth), Some((-1.0, -1.0)), "a zero-frame block must not seed");

            let mut audio = s.take_audio().ok_or("no audio")?;
            let (mut left, mut right) = ([0.0f32; 128], [0.0f32; 128]);
            assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 128));
            s.measure();

            // budget.cpp:769,840-842: the last block's shares become microseconds; an effect uses its CPU share.
            let block_us = 128.0 / rate * 1e6;
            let synth_seed = s.graph.seeded_note_cost(synth).ok_or("missing synth")?;
            assert!((synth_seed.0 - 0.01 * block_us as f32).abs() < 1e-3, "rest seed at {rate}: {synth_seed:?}");
            assert!((synth_seed.1 - 0.02 * block_us as f32).abs() < 1e-3, "note seed at {rate}: {synth_seed:?}");
            let effect_seed = s.graph.seeded_note_cost(effect).ok_or("missing effect")?;
            assert!((effect_seed.0 - 0.2 * block_us as f32).abs() < 1e-3, "effect rest seed at {rate}: {effect_seed:?}");
            assert_eq!(effect_seed.1, -1.0, "an effect has no per-note cost");
            let live = s.graph.note_cost(synth).ok_or("missing synth")?;
            assert_eq!(live.rest, -1.0, "live rest must remain unmeasured");
            assert_eq!(live.per_note, -1.0, "live per-note must remain unmeasured");

            s.forget_measurements();
            assert_eq!(s.graph.seeded_note_cost(synth), Some((0.0, 0.0)));
            assert_eq!(s.graph.seeded_note_cost(effect), Some((0.0, 0.0)));
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    #[test]
    fn plugin_key_includes_build_digest() -> Result<(), String> {
        use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};
        use oscairn_engine_core::graph::Host;
        use std::ffi::CString;

        let path = std::env::temp_dir().join(format!("oscairn-plugin-key-{}.clap", std::process::id()));
        std::fs::write(&path, b"plugin").map_err(|e| e.to_string())?;
        let host = Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor {
                path: CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?,
                id: CString::new("org.test.synth").map_err(|e| e.to_string())?,
                version: CString::new("1.0.0").map_err(|e| e.to_string())?,
                ..Descriptor::default()
            },
            inputs: Vec::new(),
            outputs: Vec::new(),
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: "plugin key test".into(),
        }));
        let mut s = test_session()?;
        let node = s.graph.add_host(Arc::new(host))?;
        s.nodes.insert(node, "synth".into());
        let key = s.plugin_key(node).ok_or("missing plugin key")?;
        let (prefix, digest) = key.split_once(' ').ok_or("plugin key has no build digest")?;
        assert_eq!(prefix, "org.test.synth@1.0.0");
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    /// A Performance saved with parts sharing an instance is split as it opens, its engine's sounds held twice meanwhile.
    #[test]
    fn a_saved_shared_engine_counts_its_sounds_twice_where_it_is_split() -> Result<(), String> {
        let mut s = test_session()?;
        s.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
        let m = Measurement { cpu: 0.01, samples: CERTAIN_BLOCKS, memory: 100 * MIB, sounds: 1, per_context: 30 * MIB, declared: 20 * MIB, ..Measurement::default() };
        s.budget.measured.insert("org.test.sampler@1.0.0".into(), m);
        let dir = std::env::temp_dir().join(format!("oscairn-split-estimate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut memory = |engines: [&str; 3], sound: &str, share: bool| -> Result<u64, String> {
            let nodes: Vec<String> = (1..=3)
                .zip(engines)
                .map(|(i, engine)| {
                    format!(
                        r#"{{"key":"node-{i}","name":"s{i}","engine":"{engine}","sound":{sound},"plugin":{{"format":"clap","id":"org.test.sampler","version":"1.0.0","pathHint":""}}}}"#
                    )
                })
                .collect();
            std::fs::write(dir.join("performance.json"), format!(r#"{{"nodes":[{}],"parts":[]}}"#, nodes.join(","))).map_err(|e| e.to_string())?;
            Ok(s.estimate_with(Some(&SavedItem::read(&dir.to_string_lossy())?), None, share, Look::Beside)?.0.memory)
        };
        let (apart, shared, sound) = (["node-1", "node-2", "node-3"], ["node-1"; 3], r#"{"channel":0,"bus":0}"#);
        assert_eq!(memory(apart, "null", false)?, 300 * MIB, "an instance each");
        assert_eq!(memory(shared, sound, true)?, 160 * MIB, "one instance and two further sounds");
        assert_eq!(memory(shared, sound, false)?, 360 * MIB, "split: an instance each, and the two sounds in the first until they have theirs");
        assert_eq!(memory(shared, "null", false)?, 300 * MIB, "effect contexts are not split");
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn set_budget_validation_and_64bit_sizes() -> Result<(), String> {
        let mut s = test_session()?;
        // 8 GiB device past 32 bits (matches budget.txt).
        s.set_budget(Budget { cpu: 0.0, device: 8 * GIB, system: GIB, floor: 512 * MIB, margin: 256 * MIB, ..Budget::default() })?;
        assert!(!s.memory_classes()); // cpu == 0 disables memory classes

        // CPU out of range or non-finite.
        for bad in [-0.1, 64.1, f64::NAN, f64::INFINITY] {
            let err = s.set_budget(Budget { cpu: bad, ..Budget::default() }).err().unwrap_or_default();
            assert_eq!(err, "a budget's cpu is a share of the audio thread's time, 0 to 64");
        }
        // appCap > device.
        let err = s.set_budget(Budget { cpu: 0.8, device: GIB, app_cap: GIB + 1, ..Budget::default() }).err().unwrap_or_default();
        assert_eq!(err, "a budget's cap on apps' reservations is within the device's memory");
        // system + floor + margin > device.
        let err = s.set_budget(Budget { cpu: 0.8, device: GIB, system: 600 * MIB, floor: 400 * MIB, margin: 200 * MIB, ..Budget::default() }).err().unwrap_or_default();
        assert_eq!(err, "a budget's system share, floor and margin must fit the device's memory");
        // Overflow-safe check when system == u64::MAX.
        assert!(s.set_budget(Budget { cpu: 0.8, device: GIB, system: u64::MAX, ..Budget::default() }).is_err());
        Ok(())
    }

    #[test]
    fn shell_memory_and_memory_state_arithmetic() -> Result<(), String> {
        let mut s = test_session()?;
        s.set_budget(Budget { cpu: 0.8, device: 4 * GIB, system: GIB, floor: GIB, margin: 512 * MIB, ..Budget::default() })?;
        assert!(s.memory_classes());
        // Shell exceeding remaining space beside system + floor + margin is refused.
        let err = s.set_shell_memory(2 * GIB).err().unwrap_or_default();
        assert_eq!(err, "the UI's memory does not fit beside the system's share, the floor and the margin");
        s.set_shell_memory(256 * MIB)?;
        let st = s.memory_state();
        assert_eq!(st.device, 4 * GIB);
        assert_eq!(st.shell, 256 * MIB);
        assert_eq!(st.reserved, GIB + 256 * MIB);
        // share = device - reserved - margin = 4096 - 1280 - 512 = 2304 MiB.
        assert_eq!(st.share, 2304 * MIB);
        Ok(())
    }

    #[test]
    fn app_launch_admission_lru_and_protection() -> Result<(), String> {
        let mut s = test_session()?;
        // 1024 MiB device: 256 system, 256 floor, 128 margin -> 384 MiB free for apps.
        s.set_budget(Budget { cpu: 0.8, device: 1024 * MIB, system: 256 * MIB, floor: 256 * MIB, margin: 128 * MIB, app_cap: 200 * MIB, ..Budget::default() })?;
        s.set_always_available(vec![AppMemory { app: "mixer".into(), reserve: 64 * MIB, ..AppMemory::default() }])?;
        // 320 MiB left for other apps.
        assert!(s.launch_app(AppMemory { app: String::new(), reserve: 0, ..AppMemory::default() }, false).is_err());
        let l1 = s.launch_app(AppMemory { app: "a".into(), reserve: 150 * MIB, ..AppMemory::default() }, false)?;
        assert!(l1.admitted);
        // Idempotent re-launch of already running app.
        assert!(s.launch_app(AppMemory { app: "a".into(), reserve: 999 * MIB, ..AppMemory::default() }, false)?.admitted);
        // Launching always-available app counts once (not double-counted).
        assert!(s.launch_app(AppMemory { app: "mixer".into(), reserve: 64 * MIB, ..AppMemory::default() }, false)?.admitted);
        assert_eq!(s.memory_state().reserved, 256 * MIB + 64 * MIB + 150 * MIB);

        let l2 = s.launch_app(AppMemory { app: "b".into(), reserve: 150 * MIB, ..AppMemory::default() }, false)?;
        assert!(l2.admitted);
        // 20 MiB left; asking for 100 MiB fails and names closable apps.
        let l3 = s.launch_app(AppMemory { app: "c".into(), reserve: 100 * MIB, ..AppMemory::default() }, false)?;
        assert!(!l3.admitted);
        assert_eq!(l3.reason, "needs 100 MiB, 20 free for apps; close a (150) or b (150)");

        // Bringing 'a' to front makes 'b' LRU in evictable().
        s.app_front("a");
        let recent = |s: &Session| s.memory_state().recent.into_iter().map(|a| a.app).collect::<Vec<_>>();
        assert_eq!(recent(&s), ["a", "b", "mixer"], "a refused launch is not listed");
        // The shell's own app, never running here, is listed and only taken off.
        s.app_front("shell.library");
        assert_eq!(recent(&s), ["shell.library", "a", "b", "mixer"]);
        s.let_go_app("shell.library", false)?;
        assert!(s.let_go_app("shell.library", false).is_err());
        assert_eq!(recent(&s), ["a", "b", "mixer"]);
        let ev: Vec<String> = s.evictable().into_iter().map(|x| x.app).collect();
        assert_eq!(ev, vec!["b", "a"]);

        // Reserve 'a' (150 <= 200 cap); reserving 'b' too would be 300 > 200 cap.
        s.reserve_app("a", "recording")?;
        assert!(s.reserve_app("b", "playing").is_err());
        assert!(s.let_go_app("a", false).is_err());
        // Lock 'b' prevents non-forced let-go.
        s.lock_app("b", true)?;
        assert!(s.let_go_app("b", false).is_err());
        // Force let-go notifies callback and moves to ending.
        let notified = Arc::new(Mutex::new(Vec::<String>::new()));
        let n_clone = Arc::clone(&notified);
        s.on_app_let_go(Some(Box::new(move |app| {
            if let Ok(mut g) = n_clone.lock() {
                g.push(app.to_owned());
            }
        })));
        s.let_go_app("b", true)?;
        assert_eq!(notified.lock().map(|g| g.clone()).unwrap_or_default(), vec!["b".to_owned()]);
        s.app_ended("b");
        assert_eq!(recent(&s), ["a", "mixer"]);
        // Unreserve 'a' and close it.
        s.reserve_app("a", "")?;
        s.app_closed("a");
        assert_eq!(s.memory_state().running.len(), 1); // only mixer
        assert_eq!(recent(&s), ["mixer"]);
        // One a Performance switch let go stays listed when its process ends.
        s.budget.recent.push(RecentApp { app: "gone".into(), let_go: true });
        s.app_closed("gone");
        assert_eq!(recent(&s), ["mixer", "gone"]);
        for i in 0..100 {
            s.app_front(&format!("app{i}"));
        }
        assert_eq!((recent(&s).len(), recent(&s).first().map(String::as_str)), (32, Some("app99")), "bounded");
        Ok(())
    }

    #[test]
    fn running_app_input_is_bounded() -> Result<(), String> {
        let mut s = test_session()?;
        assert!(s.launch_app(AppMemory { app: "x".repeat(MAX_APP_NAME_BYTES + 1), ..AppMemory::default() }, false).is_err());
        for i in 0..MAX_RUNNING_APPS {
            s.launch_app(AppMemory { app: format!("app{i}"), ..AppMemory::default() }, false)?;
        }
        assert!(s.launch_app(AppMemory { app: "overflow".into(), ..AppMemory::default() }, false).is_err());
        assert!(s.set_always_available(vec![AppMemory::default(); MAX_RUNNING_APPS + 1]).is_err());
        assert!(s.set_always_available(vec![AppMemory { app: "x".repeat(MAX_APP_NAME_BYTES + 1), ..AppMemory::default() }]).is_err());
        assert_eq!(s.memory_state().running.len(), MAX_RUNNING_APPS);
        Ok(())
    }

    /// admission.cpp's: ticks of 8 blocks at 5 %. A spike of two ticks at the whole block moves the busiest load not at all; one
    /// of three by at most their blocks' weight (24 of FAST_BLOCKS of the difference).
    #[test]
    fn busiest_load_follows_the_median_of_its_ticks() {
        let mut b = BusiestLoad::default();
        for _ in 0..2000 {
            b.add(0.05, 8);
        }
        let steady = b.fast;
        let mut most = 0f64;
        for _ in 0..2 {
            b.add(1.0, 8);
        }
        for _ in 0..500 {
            b.add(0.05, 8);
            most = most.max(b.fast);
        }
        assert!((steady - 0.05).abs() < 1e-9 && most <= steady + 1e-12, "a spike of two ticks: {steady} then {most}");
        for _ in 0..3 {
            b.add(1.0, 8);
        }
        most = 0.0;
        for _ in 0..500 {
            b.add(0.05, 8);
            most = most.max(b.fast);
        }
        assert!(most <= 0.05 + 0.95 * 24.0 / BusiestLoad::FAST_BLOCKS + 1e-9, "a spike of three ticks: {most}");
    }

    #[test]
    fn busiest_load_ignores_short_spike() {
        let mut bl = BusiestLoad::default();
        for _ in 0..4 {
            assert!(!bl.add(0.1, 100));
        }
        assert!(bl.add(0.1, 100));
        let before = bl.fast;
        // Two huge spikes out of 5 leave the median at 0.1.
        assert!(bl.add(0.95, 100));
        assert!(bl.add(0.95, 100));
        assert!(bl.fast <= 0.1001 && bl.fast >= before);
    }

    #[test]
    fn record_sample_warmup_rest_and_voice() {
        let mut m = Measurement::default();
        let mut l = Learning::default();
        // Prime baseline.
        record_sample(&mut m, &mut l, SampleInput { total_blocks: 10, total_cpu_us: 1000.0, ..SampleInput::default() }, 48000.0, 128, 20000);
        // Warmup (< 32 blocks seen): ignored.
        record_sample(&mut m, &mut l, SampleInput { total_blocks: 30, total_cpu_us: 3000.0, silent: true, sounds: 1, ..SampleInput::default() }, 48000.0, 128, 20000);
        assert_eq!(m.samples, 0);
        // Past warmup, feed enough silent ticks (128/48000 = 2666.67 us/block; 266.67 us = 0.1 share).
        let mut blocks = 30u64;
        let mut cpu_us = 3000.0f64;
        for _ in 0..6 {
            blocks += 40;
            cpu_us += 40.0 * (128.0 / 48000.0 * 1e6 * 0.1);
            record_sample(&mut m, &mut l, SampleInput { total_blocks: blocks, total_cpu_us: cpu_us, silent: true, sounds: 1, ..SampleInput::default() }, 48000.0, 128, 20000);
        }
        assert!(m.samples >= 200);
        assert!((m.rest - 0.1).abs() < 1e-4, "rest={}", m.rest);
        assert!(m.cpu > 0.0);
        // Oversized tick (> 1.0 share) is rejected.
        let prev_samples = m.samples;
        blocks += 10;
        cpu_us += 10.0 * (128.0 / 48000.0 * 1e6 * 1.5);
        record_sample(&mut m, &mut l, SampleInput { total_blocks: blocks, total_cpu_us: cpu_us, silent: true, sounds: 1, ..SampleInput::default() }, 48000.0, 128, 20000);
        assert_eq!(m.samples, prev_samples);
    }

    #[test]
    fn estimate_of_chains_fades_and_uncertain() -> Result<(), String> {
        let mut s = test_session()?;
        s.budget.budget = Budget { cpu: 0.5, memory: 200 * MIB, ..Budget::default() };
        let mut feeds = Feeds::new();
        feeds.insert("part 1".into(), vec!["part 2".into()]);
        let plugins = vec![
            Cost { name: "synth".into(), plugin: "p.synth".into(), cpu: 0.3, memory: 50 * MIB, measured: true, part: "part 1".into(), certain: true, rest: 0.3, earlier: false },
            Cost { name: "verb".into(), plugin: "p.verb".into(), cpu: 0.3, memory: 50 * MIB, measured: true, part: "part 2".into(), certain: true, rest: 0.3, earlier: false },
        ];
        // Combined chain 0.6 > 0.5 budget -> refused because rest == 0.6 too.
        let e = s.estimate_of(plugins.clone(), &[], &feeds, &Feeds::new());
        assert!(!e.fits);
        assert!((e.longest - 0.6).abs() < 1e-9);
        assert!(s.too_much(&e).contains("60%"));

        // If rest fits (0.1 each), opens as uncertain.
        let mut lower_rest = plugins;
        for c in &mut lower_rest {
            c.rest = 0.1;
        }
        let e2 = s.estimate_of(lower_rest, &[], &feeds, &Feeds::new());
        assert!(e2.fits && e2.uncertain);

        // Memory-only refusal never rescued by rest.
        let big = vec![Cost { name: "huge".into(), plugin: "p.huge".into(), cpu: 0.1, memory: 300 * MIB, measured: true, certain: true, rest: 0.05, ..Cost::default() }];
        let e3 = s.estimate_of(big, &[], &Feeds::new(), &Feeds::new());
        assert!(!e3.fits && !e3.uncertain);
        Ok(())
    }

    #[test]
    fn recording_bytes_count_in_admission() -> Result<(), String> {
        use oscairn_engine_core::recorder::{NoteTap, Taps};

        let mut s = test_session()?;
        // Recorder::set_retro creates the same committed capture allocation as record_retro.
        s.recording
            .recorder
            .set_retro(10.0, &Taps { notes: vec![NoteTap::default()], ..Taps::default() })
            .map_err(|e| format!("{e:?}"))?;
        let recording = s.recording.recorder.committed_bytes();
        assert!(recording != 0, "the regression needs a nonzero recording allocation");
        s.set_budget(Budget { cpu: 0.5, device: 1024 * MIB, system: 256 * MIB, floor: 256 * MIB, margin: 128 * MIB, ..Budget::default() })?;
        let ceiling = s.memory_ceiling();
        assert!(recording < ceiling);
        // budget.cpp:935-937,983-986,996-1005,1093-1096 counts recording beside the Performance.
        let e = Estimate { cpu: 0.0, memory: ceiling, cores: 1, ..Estimate::default() };
        assert!(!s.memory_fits(&e), "recording was omitted from memory_fits");
        assert!(s.too_much(&e).contains("recording's"), "too_much omitted recording: {}", s.too_much(&e));
        let estimated = s.estimate_of(
            vec![Cost { name: "full".into(), plugin: "p.full".into(), memory: ceiling, measured: true, certain: true, ..Cost::default() }],
            &[],
            &Feeds::new(),
            &Feeds::new(),
        );
        assert!(!estimated.fits, "estimate_of ignored committed recording bytes");
        assert!(!estimated.seamless && !estimated.fades);
        Ok(())
    }

    #[test]
    fn an_app_goes_before_a_sounding_note_is_cut() -> Result<(), String> {
        let mut s = test_session()?;
        s.budget.budget = Budget { cpu: 0.5, memory: 100, ..Budget::default() };
        let switch = |fits: bool, sounding_cut: bool| Sharing {
            estimate: Estimate { fits: true, seamless: false, fades: false, ..Estimate::default() },
            steps: Steps { fits, sounding_cut, ..Steps::default() },
            ..Sharing::default()
        };
        // budget.cpp's makeRoomFromApps: the silent plugins alone make it fit, so no app goes; a sounding one would be cut, so one does.
        assert!(!s.app_switch_tight(&switch(true, false)));
        assert!(s.app_switch_tight(&switch(true, true)));
        assert!(s.app_switch_tight(&switch(false, true)));
        let mut over = switch(true, false);
        over.estimate.memory = 101;
        assert!(s.app_switch_tight(&over), "it does not fit the memory even alone");
        Ok(())
    }

    #[test]
    fn wait_for_app_exit_resamples_the_final_state() -> Result<(), String> {
        let mut s = test_session()?;
        s.budget.budget.available = 100;
        s.budget.ending.push(AppMemory::default());
        let mut samples = [1024, 2048, 1024].into_iter();
        s.wait_for_app_exit_with(1000, || samples.next().unwrap_or(1024));
        let notice = s.performance.app_notices.last().ok_or_else(|| "missing wait notice".to_owned())?;
        // budget.cpp:681 calls low() again after the loop; the final sample is low again.
        assert!(notice.contains("still was when the wait ended"), "the final memory sample was reused: {notice}");
        Ok(())
    }

    #[test]
    fn release_residents_empty_is_zero() -> Result<(), String> {
        let mut s = test_session()?;
        assert_eq!(s.release_residents(), Released { instances: 0, bytes: 0 });
        Ok(())
    }

    #[test]
    fn measurements_persistence_forget_and_older_fallback() -> Result<(), String> {
        let mut s = test_session()?;
        let path = s.resolve_measurements_file().ok_or("no temp path")?;
        let _ = fs::remove_file(&path);
        s.budget.measured.insert(
            "org.test.synth@1.0.0#100".into(),
            Measurement { cpu: 0.2, rest: 0.05, voice: 0.02, voices: 4, memory: 16 * MIB, samples: 9000, declared: 100, sounds: 1, ..Measurement::default() },
        );
        s.budget.measured.insert(
            "org.test.synth@1.0.0#200".into(),
            Measurement { cpu: 0.4, rest: 0.1, voice: 0.04, voices: 8, memory: 32 * MIB, samples: 9000, declared: 200, sounds: 1, ..Measurement::default() },
        );
        s.budget.measurements_changed = true;
        s.save_measurements();

        // Reload in a fresh session.
        let mut s2 = test_session()?;
        s2.set_measurements_path(path.clone());
        s2.load_measurements();
        // Merged lookup across declarations takes lower median CPU (0.2) and max memory (32 MiB).
        let merged = s2.measurement_for("org.test.synth@1.0.0").ok_or("missing merged")?;
        assert!((merged.cpu - 0.2).abs() < 1e-6);
        assert_eq!(merged.memory, 32 * MIB);
        assert!(!merged.earlier);
        // Newer version borrows from older version, marked earlier.
        let newer = s2.measurement_for("org.test.synth@2.0.0").ok_or("missing older fallback")?;
        assert!(newer.earlier);
        assert_eq!(newer.memory, 32 * MIB);
        // Older version does not borrow from newer.
        assert!(s2.measurement_for("org.test.synth@0.5.0").is_none());

        // forget_measurements zeroes CPU but preserves memory and declared.
        s2.forget_measurements();
        let after = s2.measurement_for("org.test.synth@1.0.0#200").ok_or("missing after forget")?;
        assert_eq!(after.cpu, 0.0);
        assert_eq!(after.memory, 32 * MIB);
        assert_eq!(after.declared, 200);
        // And the file written then keeps the memory and no CPU (estimates.cpp reads it back).
        let written = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let own = written.split("\"org.test.synth@1.0.0#200\":").nth(1).ok_or("no record")?;
        assert!(own.starts_with(&format!(r#"{{"cpu":0,"rest":0,"voice":0,"voices":0,"memory":{},"#, 32 * MIB)), "{own}");
        let _ = fs::remove_file(&path);
        Ok(())
    }

    /// A session with memory classes and an empty Performance prepared ahead, and that one's folder.
    fn session_with_next(name: &str) -> Result<(Session, PathBuf), String> {
        let mut s = test_session()?;
        let dir = std::env::temp_dir().join(format!("oscairn-budget-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let doc = r#"{"format":"oscairn.performance","version":14,"info":{"id":"0123456789abcdef","name":"e","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},"libraries":[],"dependencies":{"items":[]},"transport":{"tempo":120,"clockSource":"internal"},"audioInputs":[],"audioOutputs":[{"id":0,"channels":2,"flags":0}],"nodes":[],"wires":[],"parts":[],"mappings":[],"pads":{"bank":0,"banks":[[],[],[],[],[],[],[],[]]},"key":{"root":0,"scale":[0,2,4,5,7,9,11]},"master":{"level":1,"pan":0},"scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"assignments":[],"lock":{"plugins":[]}}"#;
        let pad = r#"{"note":36,"channel":-1,"velocity":0,"pressure":"none"}"#;
        let bank = format!("[{}]", vec![pad; 16].join(","));
        let banks = format!("[{}]", vec![bank; 8].join(","));
        let doc = doc.replace("\"banks\":[[],[],[],[],[],[],[],[]]", &format!("\"banks\":{banks}"));
        fs::write(dir.join("performance.json"), doc).map_err(|e| e.to_string())?;
        s.prepare_performance(&dir.to_string_lossy())?;
        s.performance.prepared.as_mut().ok_or("no prepared entry")?.estimated_memory = 512 * MIB;
        s.performance.prepared_opportunistic = false;
        s.set_budget(Budget { cpu: 0.8, device: 1024 * MIB, system: 256 * MIB, floor: 256 * MIB, margin: 128 * MIB, ..Budget::default() })?;
        Ok((s, dir))
    }

    /// An app past its reservation (the `high` count of the apps' subtree) lets one item go each time it is counted, and what
    /// was counted before, or by another line, lets none go.
    #[test]
    fn an_app_past_its_reservation_lets_an_item_go() -> Result<(), String> {
        let (mut s, dir) = session_with_next("apps-high")?;
        s.budget.apps_cgroup = Some(dir.clone());
        let mut kept = |low: u64, high: u64| -> Result<bool, String> {
            fs::write(dir.join("memory.events"), format!("low {low}\nhigh {high}\nmax 0\noom 0\noom_kill 0\noom_group_kill 0\n")).map_err(|e| e.to_string())?;
            s.budget.memory_ordered = None; // a second later
            s.order_memory();
            Ok(s.performance.prepared.is_some())
        };
        assert!(kept(0, 7)?, "counted before this engine looked");
        assert!(kept(9, 7)?, "nothing new");
        assert!(!kept(9, 8)?, "one more: the next entry goes");
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn launch_app_offers_and_drops_prepared_next() -> Result<(), String> {
        let (mut s, dir) = session_with_next("prepared")?;
        let app = AppMemory { app: "editor".into(), reserve: 256 * MIB, ..AppMemory::default() };
        let offered = s.launch_app(app.clone(), false)?;
        assert!(!offered.admitted && offered.offer_next, "{offered:?}");
        assert_eq!(offered.reason, "needs 256 MiB; letting the next entry, prepared ahead, go would make room (it then loads when you go to it)");
        assert!(s.performance.prepared.is_some());
        let dropped = s.launch_app(app, true)?;
        assert!(dropped.admitted && !dropped.offer_next, "{dropped:?}");
        assert!(s.performance.prepared.is_none());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pressure_trigger_follows_memory_classes() -> Result<(), String> {
        if crate::sys::MemoryPressure::arm(true).is_none() {
            eprintln!("skipped: no PSI trigger here (/proc/pressure/memory)");
            return Ok(());
        }
        let mut s = test_session()?;
        s.set_budget(Budget { cpu: 0.8, device: 4 * GIB, system: GIB, floor: GIB, margin: 512 * MIB, ..Budget::default() })?;
        let armed = s.budget.pressure.is_some();
        s.set_budget(Budget::default())?;
        let disarmed = s.budget.pressure.is_none();
        assert!(armed, "memory classes did not arm the PSI trigger");
        assert!(disarmed, "disabling memory classes left the PSI trigger armed");
        Ok(())
    }

    /// An instance's memory is the one with the fewest sounds seen, the most any instance holds in a tick, and what each
    /// sound past those adds the most seen.
    #[test]
    fn an_instances_memory_and_each_further_sounds_are_learned() {
        let mut m = Measurement::default();
        assert!(record_memory(&mut m, 100, 3, false, true));
        assert_eq!((m.memory, m.sounds, m.per_context), (100, 3, 0));
        assert!(record_memory(&mut m, 160, 5, false, true), "two sounds more");
        assert_eq!((m.memory, m.sounds, m.per_context), (100, 3, 30));
        assert!(record_memory(&mut m, 40, 1, false, true), "fewer sounds: the instance's own figure");
        assert_eq!((m.memory, m.sounds, m.per_context), (40, 1, 30));
        assert!(!record_memory(&mut m, 30, 1, true, true), "a smaller copy read the same tick");
        assert!(record_memory(&mut m, 30, 1, false, true));
        assert_eq!(m.memory, 30, "the next tick's own reading");
        assert!(!record_memory(&mut m, 0, 1, false, false), "a plugin that reports none");
    }

    #[test]
    fn nonleading_shared_context_uses_further_part_cost() -> Result<(), String> {
        use oscairn_clap_host::{Descriptor, Instance, Port, StandInPlugin};
        use oscairn_engine_core::context::{Engine, SoundContext};
        use oscairn_engine_core::graph::Host;

        let mut session = test_session()?;
        let (mut graph, _audio) = Graph::new(48000.0, 256).map_err(|e| e.0)?;
        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: vec![
                Port { id: 1, name: Default::default(), channels: 2, flags: 1 },
                Port { id: 2, name: Default::default(), channels: 2, flags: 0 },
            ],
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let engine = Engine::new(host, 99);
        let first = SoundContext::new(engine.clone(), 0, 0, Some(1), true)?;
        let second = SoundContext::new(engine, 1, 1, Some(2), true)?;
        graph.add_host(Arc::new(Host::Context(first)))?;
        let second = graph.add_host(Arc::new(Host::Context(second)))?;
        let key = session.plugin_key_in(&graph, second).ok_or("no plugin key")?;
        let measured = Measurement { declared: 100, memory: 40, sounds: 2, per_context: 30, ..Measurement::default() };
        session.budget.measured.insert(key.clone(), measured.clone());
        assert_eq!(session.node_cost_in(&graph, second, "", 0).memory, 0);
        // Measured only under a declaration of its own: found as measurementFor finds it (budget.cpp's nodeCost).
        session.budget.measured.clear();
        session.budget.measured.insert(format!("{key}#100"), measured);
        assert_eq!(session.node_cost_in(&graph, second, "", 0).memory, 0);
        // What it takes to render is shared by both sounds on it, so each is measured at its own share (RFC 0045).
        let host = graph.node(second).map(|n| n.host.clone()).ok_or("no node")?;
        assert_eq!(session.sounding_on(second, &host, 0).2, 2, "the sounds on its instance");
        Ok(())
    }

    /// Issue 901: the FANTOM-07's figures. The free part of the kernel's CMA reserve is in MemAvailable, but no worker gets it.
    #[test]
    fn the_kernels_cma_reserve_is_not_usable_memory() {
        let meminfo = |available: u64, cma: &str| format!("MemTotal:         975768 kB\nMemFree:          208824 kB\nMemAvailable:   {available} kB\nCmaTotal:         327680 kB\n{cma}");
        assert_eq!(usable_memory(&meminfo(245_000, "CmaFree:          180188 kB\n")), (245_000 - 180_188) * 1024);
        // At each kill the reserve was more than all of MemAvailable: short, not 0, which is "not known" and lets nothing go.
        assert_eq!(usable_memory(&meminfo(173_000, "CmaFree:          180188 kB\n")), 1024);
        assert_eq!(usable_memory(&meminfo(245_000, "")), 245_000 * 1024, "a kernel without CMA");
        assert_eq!(usable_memory("MemFree: 208824 kB\nCmaFree: 180188 kB\n"), 0, "not known");
        assert_eq!(usable_memory("MemAvailable: lots kB\n"), 0, "not known");
    }

    #[test]
    fn sharing_fallback_and_memory_fit_include_all_memory() {
        assert!(!Session::memory_fits_with_recording(100, 60, 50));
        assert!(Session::memory_fits_with_recording(100, 40, 50));
        assert!(Session::memory_fits_with_recording(0, u64::MAX, u64::MAX));
        assert!(!Session::keep_apart(false, false, true, 1.0, false));
        assert!(Session::keep_apart(false, true, true, 1.0, false));
        assert!(Session::keep_apart(false, false, false, 1.0, false));
        assert!(Session::keep_apart(true, false, true, 1.0, false));
    }
}

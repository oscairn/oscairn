// SPDX-License-Identifier: AGPL-3.0-or-later
//! The library (RFC 0021, RFC 0023): the items of every type it indexes in the user's folders and
//! the installed libraries, their index (library/index.sqlite, a cache of what was read), the
//! user's favorites, recents and tags (library/user.json), the folders indexed in place and their
//! extractors' runs. Ported from core/control/src/library.cpp's Library, Library::Index and
//! Library::Extraction, removeStaleStaging, stagingFolder and timeKnown, function by function. The C++
//! keeps the known item types in one global list; here the library owns them (`types`).

use super::info::{dormant_document, managed_content_hash_file, read_bounded, read_dormant_info_file, read_info_file, sha256_file, valid_color, Origin, MAX_FILE};
use super::item_types::{add_item_type, item_type, read_declared_type, remove_item_type, ItemType};
use super::setlist::{setlist_from_version_1, write_setlist};
use crate::json::{self, quote, Value};
use oscairn_package::rules::{plain_id, safe_path};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

const MAX_TAGS: usize = 32;
const MAX_TAG: usize = 64;
const MAX_RECENT: usize = 50;
// shortcut: at most this many entries walked in the folders indexed in place at each rescan; watching the folders (not built) would end the walk.
pub const MAX_IN_PLACE: usize = 100_000;
/// package.h's maxManifestBytes: an installed library's library.json.
pub const MAX_MANIFEST: u64 = 64 << 20;
// An extractor's run (RFC 0023 step 4): a fresh process per file, ended at these.
const EXTRACT_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const MAX_EXTRACTED: usize = 64 * 1024;
const EXTRACT_MEMORY: u64 = 256 << 20;

pub type Fields = Vec<(String, String)>;

/// An item listed, as Control::LibraryItem holds what the library fills in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryItem {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub description: String,
    pub path: String,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub recent: u32,
    pub color: String,
    pub revision: String,
    pub hash: String,
    /// The document's own version (RFC 0052); 0 for types without a document version.
    pub version: u32,
    /// The installed library holding it; empty for the user's own.
    pub library: String,
    pub origin: Origin,
    pub read_only: bool,
    pub in_place: bool,
    pub fields: Fields,
    /// Its info block's fits (RFC 0052), canonical JSON as `Info::fits` holds it; "?" in an index row from before them.
    pub fits: String,
}

impl Default for LibraryItem {
    fn default() -> Self {
        LibraryItem {
            id: String::new(),
            kind: "performance".into(),
            name: String::new(),
            description: String::new(),
            path: String::new(),
            tags: Vec::new(),
            favorite: false,
            recent: 0,
            color: String::new(),
            revision: String::new(),
            hash: String::new(),
            version: 0,
            library: String::new(),
            origin: Origin::default(),
            read_only: false,
            in_place: false,
            fields: Vec::new(),
            fits: String::new(),
        }
    }
}

/// Control::LibraryQuery: kind one type's kind (empty: every type); types by ID or kind, any of
/// them; source "mine", an installed library's ID, or empty for all; id that item only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryQuery {
    pub text: String,
    pub tags: Vec<String>,
    pub favorites: bool,
    pub recent: bool,
    pub limit: u32,
    pub kind: String,
    pub source: String,
    pub id: String,
    pub types: Vec<String>,
    /// RFC 0052: items whose document version is above it are left out (0: any).
    pub max_version: u32,
    /// RFC 0052: {field, value}: items whose fits name the field without the value are left out.
    pub fits: Option<(String, i64)>,
}

impl Default for LibraryQuery {
    fn default() -> Self {
        LibraryQuery {
            text: String::new(),
            tags: Vec::new(),
            favorites: false,
            recent: false,
            limit: 200,
            kind: String::new(),
            source: String::new(),
            id: String::new(),
            types: Vec::new(),
            max_version: 0,
            fits: None,
        }
    }
}

/// Control::LibraryResult: tags over every match with their counts (but those hidden), the tags' colors, the hidden tags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryResult {
    pub items: Vec<LibraryItem>,
    pub tags: Vec<(String, u32)>,
    pub total: u32,
    pub tag_colors: Vec<(String, String)>,
    pub hidden_tags: Vec<String>,
    /// What the items of the types asked for (their version and fits too) come from and are tagged with, whatever else
    /// narrowed the matches: the sources (`mine`, a library's ID) and the tags but those hidden (#925).
    pub sources: Vec<String>,
    pub type_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstalledLibrary {
    pub id: String,
    pub name: String,
    pub items: u32,
}

// Format 4's required init library is <package>.init, even with a minimal library.json. Other
// dotted parts need an explicit safe Types/ declaration; a dependent package with the same prefix
// but no such declaration is not the owner's library part.
fn dotted_part<'a>(id: &'a str, owner: &str) -> Option<&'a str> {
    let part = id.strip_prefix(owner)?.strip_prefix('.')?;
    (!part.is_empty() && !part.starts_with('.')).then_some(part)
}

// Hash only each known type's canonical installed manifest. This is bounded by unique types,
// excludes duplicate files and links, and still matches an archive's original filename in files.
fn type_manifest_hashes(home: &Path, types: &[ItemType]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // A registered type's ID already passed item_types' rules (up to 128 bytes), not the 64-byte package ID rule.
    for t in types.iter().filter(|t| !t.owner.is_empty() && plain_id(&t.owner)) {
        let file = home.join("Types").join(&t.owner).join(format!("{}.json", t.id));
        let Ok(bytes) = read_regular_bounded(&file, 64 * 1024) else { continue };
        let Ok(parsed) = read_declared_type(types, &bytes, &t.owner) else { continue };
        if parsed.id == t.id && parsed.owner == t.owner {
            out.insert(sha256(&bytes), t.id.clone());
        }
    }
    out
}

fn record_type_declarations(
    doc: Option<&Value>,
    id: &str,
    types: &[ItemType],
    hashes: &BTreeMap<String, String>,
    out: &mut HashMap<String, BTreeSet<String>>,
) {
    let Some(doc) = doc else { return };
    let Some(Value::Object(files)) = doc.member("files") else { return };
    for (path, value) in files {
        let Value::String(digest) = value else { continue };
        // The package format's safe_path and SHA-256 rules (core/package/rust/src/rules.rs, lib.rs).
        if !oscairn_package::is_sha256(digest) || !safe_path(path) || !path.starts_with("Types/") || !path.ends_with(".json") {
            continue;
        }
        let Some((owner, tail)) = path.strip_prefix("Types/").and_then(|rest| rest.split_once('/')) else { continue };
        let Some(type_id) = hashes.get(digest) else { continue };
        if tail.contains('/') || !plain_id(owner) || dotted_part(id, owner).is_none() ||
            !types.iter().any(|t| &t.id == type_id && t.owner == owner)
        {
            continue;
        }
        out.entry(id.to_owned()).or_default().insert(type_id.clone());
    }
}

fn owner_installed(installed: &[InstalledLibrary], declarations: &HashMap<String, BTreeSet<String>>, t: &ItemType) -> bool {
    if t.owner.is_empty() {
        return false;
    }
    installed.iter().any(|l| {
        if l.id == t.owner {
            return true;
        }
        let Some(part) = dotted_part(&l.id, &t.owner) else { return false };
        part == "init" || declarations.get(&l.id).is_some_and(|ids| ids.contains(&t.id))
    })
}

/// fs::last_write_time(file).time_since_epoch().count() as each platform's standard library gives
/// it, so an index the C++ wrote stays good: libc++ counts nanoseconds from 1970, libstdc++
/// nanoseconds from 2174-01-01, MSVC 100 ns ticks from 1601-01-01.
pub fn stamp(file: &Path) -> Option<i64> {
    let time = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
    let unix: i128 = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    let count = if cfg!(windows) {
        unix / 100 + 116_444_736_000_000_000
    } else if cfg!(target_os = "linux") {
        unix - 6_437_664_000 * 1_000_000_000
    } else {
        unix
    };
    Some(count as i64)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// std::random_device's 32 bits, as far as an ID or a folder's name needs them.
fn random() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish() as u32
}

pub(crate) fn random_id() -> String {
    format!("{:08x}{:08x}", random(), random())
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn hidden(path: &Path) -> bool {
    name_of(path).starts_with('.')
}

fn is_dir(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// A saved item a crash left set aside (versions::replace_folder), put back where nothing took its place.
fn restore_set_aside(folder: &Path) {
    for old in entries(folder) {
        let name = name_of(&old);
        let Some(item) = name.strip_prefix('.').and_then(|n| n.strip_suffix(".old")).filter(|n| !n.is_empty()) else { continue };
        let item = folder.join(item);
        if real_dir(&old) && std::fs::symlink_metadata(&item).is_err() {
            let _ = std::fs::rename(&old, &item);
        }
    }
}

// A directory itself, not a link to one: package folders are never followed out of the data folder.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

// Package input is never followed through a link or special file, and never read past the caller's
// format limit (64 KiB for type manifests, MAX_MANIFEST for library.json), even if it grows mid-read.
fn read_regular_bounded(file: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let cannot = || format!("cannot read {}", file.display());
    if !std::fs::symlink_metadata(file).is_ok_and(|m| m.is_file()) {
        return Err(cannot());
    }
    let opened = std::fs::File::open(file).map_err(|_| cannot())?;
    if !opened.metadata().is_ok_and(|m| m.is_file()) {
        return Err(cannot());
    }
    read_at_most(opened, limit).map_err(|large| if large { format!("{} is too large", file.display()) } else { cannot() })
}

// Err(true): more than limit bytes; Err(false): a read error.
fn read_at_most(reader: impl std::io::Read, limit: u64) -> Result<Vec<u8>, bool> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    reader.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|_| false)?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > limit) {
        return Err(true);
    }
    Ok(bytes)
}

fn parse(text: &[u8]) -> Option<Value> {
    if json::preflight(text, 32).is_some() {
        return None;
    }
    json::parse(text)
}

fn str(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err("expected a string".to_owned()),
    }
}

fn strings(v: Option<&Value>) -> Result<Vec<String>, String> {
    match v {
        Some(Value::Array(items)) => items.iter().map(|e| str(Some(e))).collect(),
        _ => Err("expected a list".to_owned()),
    }
}

fn list(values: &[String]) -> String {
    format!("[{}]", values.iter().map(|v| quote(v)).collect::<Vec<_>>().join(","))
}

pub fn fields_json(fields: &Fields) -> String {
    format!("{{{}}}", fields.iter().map(|(k, v)| format!("{}:{}", quote(k), quote(v))).collect::<Vec<_>>().join(","))
}

/// What an extractor answered, checked as the untrusted text it is: one JSON object, its identity a
/// SHA-256 in lowercase hex (required for a payload identity), its fields text or numbers of at
/// most 256 bytes of UTF-8 with no control characters, each once. Fields its type does not declare
/// are dropped; anything else wrong refuses the whole answer. Returns the identity and the fields.
pub fn read_extracted(out: &[u8], t: &ItemType) -> Result<(String, Fields), String> {
    if out.len() > MAX_EXTRACTED {
        return Err("its answer is too large".into());
    }
    if let Some(why) = json::preflight(out, 4) {
        return Err(format!("its answer is not JSON: {why}"));
    }
    let Some(d @ Value::Object(_)) = parse(out) else { return Err("its answer is not a JSON object".into()) };
    let mut identity = String::new();
    if let Some(id) = d.member("identity") {
        let Value::String(id) = id else { return Err("its identity is not text".into()) };
        identity = id.clone();
        if identity.len() != 64 || !identity.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
            return Err("its identity is not a SHA-256".into());
        }
    }
    if t.identity == "payload" && identity.is_empty() {
        return Err("it gave no identity".into());
    }
    let mut fields: Fields = Vec::new();
    if let Some(f) = d.member("fields") {
        let Value::Object(members) = f else { return Err("its fields are not an object".into()) };
        for (key, v) in members {
            if !t.fields.iter().any(|f| &f.id == key) {
                continue;
            }
            if fields.iter().any(|(k, _)| k == key) {
                return Err(format!("it gave the field {key} twice"));
            }
            let value = match v {
                Value::String(s) | Value::Number(s) => s.clone(),
                _ => return Err(format!("its field {key} is neither text nor a number")),
            };
            // Escapes decoded, the value is checked again: no control characters, and so the preflight checks only its UTF-8.
            if value.len() > 256 || value.bytes().any(|c| c < 32 || c == 127) || json::preflight(value.as_bytes(), usize::MAX).is_some() {
                return Err(format!("its field {key} is too long or not plain UTF-8 text"));
            }
            fields.push((key.clone(), value));
        }
    }
    Ok((identity, fields))
}

/// Extractors at work (RFC 0023 step 4): one thread, off the control and audio threads, runs each
/// file's extractor in a process of its own, one at a time, and keeps what it answered for the next
/// rescan to take. A run that fails, hangs, grows too large or answers wrongly costs that file its
/// fields (and a payload identity: its path's stands in), nothing else.
struct Extraction {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
}

struct Job {
    path: String,
    modified: i64,
    t: ItemType,
}

struct Done {
    modified: i64,
    id: String,
    fields: Fields,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    pending: HashSet<String>, // paths queued or under way
    done: BTreeMap<String, Done>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>, // this thread's and the library's
    wake: Condvar,
    stop: AtomicBool,
    fresh: AtomicBool, // answers the last rescan has not taken
}

impl Extraction {
    fn new(helper: String) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let worker = std::thread::Builder::new().name("oscairn-extract".into()).spawn(move || {
            oscairn_engine_core::process::unlock_stack();
            extract(&helper, &s)
        });
        let worker = worker.ok();
        Extraction { shared, worker }
    }

    fn add(&self, job: Job) {
        let Ok(mut q) = self.shared.queue.lock() else { return };
        if !q.pending.insert(job.path.clone()) {
            return;
        }
        q.jobs.push_back(job);
        self.shared.wake.notify_one();
    }

    /// The answer for path, when there is one for this version of the file.
    fn take(&self, path: &str, modified: i64) -> Option<Done> {
        let d = self.shared.queue.lock().ok()?.done.remove(path)?;
        (d.modified == modified).then_some(d)
    }
}

impl Drop for Extraction {
    fn drop(&mut self) {
        // stop also ends a run under way
        if let Ok(_q) = self.shared.queue.lock() {
            self.shared.stop.store(true, Ordering::SeqCst);
        }
        self.shared.wake.notify_all();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn extract(helper: &str, s: &Shared) {
    use oscairn_clap_host::isolated::{run_isolated, Outcome};
    loop {
        let job = {
            let Ok(mut q) = s.queue.lock() else { return };
            loop {
                if s.stop.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(job) = q.jobs.pop_front() {
                    break job;
                }
                q = match s.wake.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            }
        };
        let mut d = Done { modified: job.modified, id: String::new(), fields: Vec::new() };
        let arguments = [helper.to_owned(), "--extract".into(), job.t.extractor.clone(), job.path.clone()];
        let memory = |pid: u32| crate::sys::resident_bytes(pid);
        let r = run_isolated(&arguments, EXTRACT_TIMEOUT, MAX_EXTRACTED, Some(&s.stop), EXTRACT_MEMORY, Some(&memory));
        let why = match r.outcome {
            Outcome::Exited => match read_extracted(&r.output, &job.t) {
                Ok((id, fields)) => {
                    d.fields = fields;
                    if job.t.identity == "payload" {
                        d.id = id;
                    }
                    String::new()
                }
                Err(e) => e,
            },
            Outcome::TimedOut => "it ran too long".into(),
            Outcome::Oversized => "its answer is too large".into(),
            Outcome::OverMemory => "it used too much memory".into(),
            Outcome::Failed => "it failed or crashed".into(),
            _ => "it did not start".into(),
        };
        if s.stop.load(Ordering::SeqCst) {
            return;
        }
        if !why.is_empty() {
            let tail = if r.stderr_tail.is_empty() { String::new() } else { format!(": {}", r.stderr_tail) };
            eprintln!("oscairn: no fields for {}: {why}{tail}", job.path);
        }
        if d.id.is_empty() {
            d.id = if job.t.identity == "content" { sha256_file(Path::new(&job.path)).unwrap_or_else(|_| sha256(job.path.as_bytes())) } else { sha256(job.path.as_bytes()) };
        }
        let Ok(mut q) = s.queue.lock() else { return };
        q.pending.remove(&job.path);
        q.done.insert(job.path, d);
        s.fresh.store(true, Ordering::SeqCst);
    }
}

type Rows = HashMap<String, (i64, LibraryItem)>;

const COLUMNS: &str = "path,kind,modified,id,name,description,tags,color,revision,hash,origin_library,origin_item,origin_hash,fields,document_version,fits";
const INSERT: &str = "INSERT OR REPLACE INTO items VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)";
const REMOVE: &str = "DELETE FROM items WHERE path=?1";

/// The index (RFC 0023 step 5): what was read of each file, by path, with the file's time, in
/// SQLite under library/. A cache: one that does not open, fails SQLite's check or is of another
/// version is deleted and built again from the files; a row the library could not have written is
/// not used, its file read again. Written in one transaction a rescan, only where something
/// changed. Without a database (one that cannot be made), the rows live in memory.
struct Index {
    modified: HashMap<String, i64>, // each row's file time, by path
    // Rows whose path is not UTF-8, which the Rust cannot list: removed at the next keep, as the C++ removes rows of paths it did not find.
    foreign: Vec<Vec<u8>>,
    file: PathBuf,
    db: Option<rusqlite::Connection>,
    writing: bool,
}

impl Index {
    fn new(file: PathBuf) -> Self {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut index = Index { modified: HashMap::new(), foreign: Vec::new(), file, db: None, writing: false };
        if index.open() {
            return index;
        }
        index.db = None;
        for end in ["", "-wal", "-shm", "-journal"] {
            let mut name = index.file.clone().into_os_string();
            name.push(end);
            let _ = std::fs::remove_file(name);
        }
        if !index.open() {
            index.db = None;
            eprintln!("oscairn: the library's index {} cannot be kept; each start reads every file", index.file.display());
        }
        index
    }

    fn open(&mut self) -> bool {
        use rusqlite::{types::ValueRef, Connection, OpenFlags};
        let Ok(db) = Connection::open_with_flags(&self.file, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
            return false;
        };
        let _ = db.busy_timeout(Duration::from_millis(2000)); // another session's library on the same data folder (tests)
        let single = |sql: &str| -> String {
            db.query_row(sql, [], |r| {
                Ok(match r.get_ref(0)? {
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    ValueRef::Integer(i) => i.to_string(),
                    _ => String::new(),
                })
            })
            .unwrap_or_default()
        };
        if single("PRAGMA quick_check") != "ok" {
            return false;
        }
        let version = single("PRAGMA user_version");
        if version == "0"
            && db
                .execute_batch(
                    "CREATE TABLE items(path TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, modified INTEGER NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, \
                     description TEXT NOT NULL, tags TEXT NOT NULL, color TEXT NOT NULL, revision TEXT NOT NULL, hash TEXT NOT NULL, origin_library TEXT NOT NULL, \
                     origin_item TEXT NOT NULL, origin_hash TEXT NOT NULL, fields TEXT NOT NULL, document_version INTEGER NOT NULL, fits TEXT NOT NULL) WITHOUT ROWID; PRAGMA user_version=3",
                )
                .is_err()
        {
            return false;
        }
        if version == "1" && db.execute_batch("ALTER TABLE items ADD COLUMN document_version INTEGER NOT NULL DEFAULT 0").is_err() {
            return false;
        }
        // RFC 0052: each item's fits; "?" in a row from before, so its file is read again.
        if (version == "1" || version == "2") && db.execute_batch("ALTER TABLE items ADD COLUMN fits TEXT NOT NULL DEFAULT '?'; PRAGMA user_version=3").is_err() {
            return false;
        }
        if version != "0" && version != "1" && version != "2" && version != "3" {
            return false;
        }
        let _ = db.pragma_update(None, "journal_mode", "WAL");
        let _ = db.pragma_update(None, "synchronous", "NORMAL");
        if db.prepare_cached(INSERT).is_err() || db.prepare_cached(REMOVE).is_err() {
            return false;
        }
        self.db = Some(db);
        true
    }

    fn load(&mut self, types: &[ItemType]) -> Rows {
        use rusqlite::types::ValueRef;
        let mut rows = Rows::new();
        let Some(db) = &self.db else { return rows };
        let Ok(mut select) = db.prepare(&format!("SELECT {COLUMNS} FROM items")) else { return rows };
        let Ok(mut found) = select.query([]) else { return rows };
        while let Ok(Some(row)) = found.next() {
            let bytes = |c: usize| -> Result<&[u8], String> {
                match row.get_ref(c) {
                    Ok(ValueRef::Text(t)) => Ok(t),
                    _ => Err("not text".into()),
                }
            };
            let text = |c: usize| -> Result<String, String> { String::from_utf8(bytes(c)?.to_vec()).map_err(|_| "not UTF-8".to_owned()) };
            let Ok(raw) = bytes(0) else { continue };
            let Ok(path) = String::from_utf8(raw.to_vec()) else {
                if matches!(row.get_ref(2), Ok(ValueRef::Integer(_))) {
                    self.foreign.push(raw.to_vec());
                }
                continue;
            };
            let Ok(ValueRef::Integer(time)) = row.get_ref(2) else { continue };
            self.modified.insert(path.clone(), time); // known, so a rescan removes it when its file is gone
            let read = || -> Result<Option<LibraryItem>, String> {
                let mut item = LibraryItem {
                    path: path.clone(),
                    kind: text(1)?,
                    id: text(3)?,
                    name: text(4)?,
                    description: text(5)?,
                    color: text(7)?,
                    revision: text(8)?,
                    hash: text(9)?,
                    version: match row.get_ref(14) {
                        Ok(ValueRef::Integer(v)) if v >= 0 && v <= u32::MAX as i64 => v as u32,
                        _ => return Err("not a document version".into()),
                    },
                    origin: Origin { library: text(10)?, item: text(11)?, hash: text(12)? },
                    fits: text(15)?,
                    ..LibraryItem::default()
                };
                let (tags, fields) = (parse(text(6)?.as_bytes()), parse(text(13)?.as_bytes()));
                item.tags = strings(tags.as_ref())?;
                let Some(Value::Object(members)) = fields else { return Ok(None) };
                for (k, v) in &members {
                    item.fields.push((k.clone(), str(Some(v))?));
                }
                Ok(Some(item))
            };
            // Not a row the library wrote: its file is read again.
            let Ok(Some(item)) = read() else { continue };
            // What the library writes, and nothing else.
            let small = |s: &str, n: usize| s.len() <= n;
            if item.id.is_empty()
                || !small(&item.id, 64)
                || !small(&item.name, 1024)
                || !small(&item.description, 4096)
                || !valid_color(&item.color)
                || item_type(types, &item.kind).is_none()
                || !small(&item.revision, 128)
                || !small(&item.hash, 128)
                || !small(&item.origin.library, 128)
                || !small(&item.origin.item, 128)
                || !small(&item.origin.hash, 128)
                || item.tags.len() > MAX_TAGS
                || item.tags.iter().any(|t| t.is_empty() || t.len() > MAX_TAG)
                || item.fields.len() > 32
                || item.fields.iter().any(|(_, v)| v.len() > 256)
                || !small(&item.fits, 32 * (34 + 64 * 21))
            {
                continue;
            }
            rows.entry(path).or_insert((time, item));
        }
        rows
    }

    fn begin(&mut self) {
        if let (false, Some(db)) = (self.writing, &self.db) {
            self.writing = db.execute_batch("BEGIN").is_ok();
        }
    }

    fn commit(&mut self) {
        if let (true, Some(db)) = (self.writing, &self.db) {
            let _ = db.execute_batch("COMMIT");
        }
        self.writing = false;
    }

    fn put(&mut self, item: &LibraryItem, time: i64) {
        self.modified.insert(item.path.clone(), time);
        if self.db.is_none() {
            return;
        }
        self.begin();
        let Some(db) = &self.db else { return };
        let values = rusqlite::params![
            item.path,
            item.kind,
            time,
            item.id,
            item.name,
            item.description,
            list(&item.tags),
            item.color,
            item.revision,
            item.hash,
            item.origin.library,
            item.origin.item,
            item.origin.hash,
            fields_json(&item.fields),
            item.version,
            item.fits
        ];
        // a cache: a row not written is read again from its file
        let _ = db.prepare_cached(INSERT).and_then(|mut s| s.execute(values));
    }

    /// Forgets every row but those of paths, and writes what changed.
    fn keep(&mut self, paths: &HashSet<String>) {
        let gone: Vec<String> = self.modified.keys().filter(|p| !paths.contains(*p)).cloned().collect();
        let foreign = std::mem::take(&mut self.foreign);
        if self.db.is_some() && (!gone.is_empty() || !foreign.is_empty()) {
            self.begin();
        }
        if let Some(db) = &self.db {
            for p in &gone {
                let _ = db.prepare_cached(REMOVE).and_then(|mut s| s.execute([p]));
            }
            for p in &foreign {
                let _ = db.prepare_cached(REMOVE).and_then(|mut s| s.execute([rusqlite::types::ToSqlOutput::Borrowed(rusqlite::types::ValueRef::Text(p))]));
            }
        }
        for p in gone {
            self.modified.remove(&p);
        }
        self.commit();
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        self.commit();
    }
}

/// The library: the items of every type it indexes, found by scanning, with their info blocks
/// read from each file. Files first: the index under library/ is a cache of what was read, kept by
/// each file's time so a rescan reads only what changed. Favorites and recents are the user's own,
/// in library/user.json, never in the items' files. Control thread.
pub struct Library {
    /// The item types this device knows: Oscairn's own and those packages declared (Types/).
    pub types: Vec<ItemType>,
    home: PathBuf,
    libraries: PathBuf,
    cache: PathBuf,
    scan: String,
    installed: Vec<InstalledLibrary>,
    installed_type_declarations: HashMap<String, BTreeSet<String>>,
    items: Vec<LibraryItem>,
    all_items: Vec<LibraryItem>,
    favorites: Vec<String>,
    recent: Vec<String>,
    hidden_tags: Vec<String>,
    folders: Vec<String>,
    tag_colors: BTreeMap<String, String>,
    index: Option<Index>,        // opened at the first rescan
    extraction: Option<Extraction>, // started when a file first needs its extractor
    listing: Option<&'static ItemListing>, // where each rescan publishes what oscairn.assets draft 5 lists (RFC 0052)
}

/// What a listing published: the library's types and every item, at its last rescan.
pub type Listed = Arc<(Vec<ItemType>, Vec<LibraryItem>)>;
/// RFC 0052: what oscairn.assets draft 5's list reads, from any thread and apart from the Session, which may be inside a call
/// to the plugin: the session's library at its last rescan, or one the list opened before the session did, for it to take.
#[derive(Default)]
pub struct ItemListing {
    listed: Mutex<Option<Listed>>,
    opened: Mutex<Option<Library>>,
    closed: AtomicBool, // the session is gone: nothing is listed, and nothing opened
}
impl ItemListing {
    /// What to list from: the last published, else a library opened now and kept for the session (none once closed).
    pub fn listed(&'static self) -> Option<Listed> {
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        if let Some(listed) = lock(&self.listed).clone() {
            return Some(listed);
        }
        let mut library = Library::new(Path::new(""), super::item_types::built_in(), "").ok()?;
        library.publish_to(self);
        let listed = lock(&self.listed).clone();
        lock(&self.opened).get_or_insert(library);
        listed
    }
    /// The library the list opened, for the session to keep as its own.
    pub fn take_opened(&self) -> Option<Library> {
        lock(&self.opened).take()
    }
    /// The session let its library go (its types changed): the next list opens it again.
    pub fn forget(&self) {
        *lock(&self.listed) = None;
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        *lock(&self.listed) = None;
        *lock(&self.opened) = None;
    }
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Library {
    /// The library of `home` (empty: data_home()), knowing `types` (item_types::built_in() to
    /// start) and those installed there; `scan` the oscairn-plugin-scan helper that runs
    /// extractors (empty: the placement policy's at each rescan; without one, in-place files are listed by name and path only).
    pub fn new(home: &Path, types: Vec<ItemType>, scan: &str) -> Result<Self, String> {
        let home = if home.as_os_str().is_empty() { super::data_home()? } else { home.to_path_buf() };
        let mut l = Library {
            types,
            libraries: home.join("Libraries"),
            cache: home.join("library"),
            home,
            scan: scan.to_owned(),
            installed: Vec::new(),
            installed_type_declarations: HashMap::new(),
            items: Vec::new(),
            all_items: Vec::new(),
            favorites: Vec::new(),
            recent: Vec::new(),
            hidden_tags: Vec::new(),
            folders: Vec::new(),
            tag_colors: BTreeMap::new(),
            index: None,
            extraction: None,
            listing: None,
        };
        remove_stale_staging(&l.home);
        l.read_user();
        let _ = std::fs::remove_file(l.cache.join("index.json")); // the index before step 5's
        // The item types packages installed here (RFC 0023 step 3), Types/<package ID>/<type ID>.json.
        let types_root = l.home.join("Types");
        for owner in if real_dir(&types_root) { entries(&types_root) } else { Vec::new() } {
            if !real_dir(&owner) {
                continue;
            }
            for file in entries(&owner) {
                if file.extension().is_none_or(|x| x != "json") || hidden(&file) {
                    continue;
                }
                let added = read_regular_bounded(&file, 64 * 1024).and_then(|text| read_declared_type(&l.types, &text, &name_of(&owner))).and_then(|t| {
                    if item_type(&l.types, &t.id).is_none() {
                        add_item_type(&mut l.types, t)?;
                    }
                    Ok(())
                });
                if let Err(e) = added {
                    eprintln!("oscairn: the item type {} is not known: {e}", file.display());
                }
            }
        }
        // The Setlist app's own files from before setlists were library items (version 1), each
        // made a library setlist once, the file removed (docs/setlist-format.md).
        let old: Vec<PathBuf> = entries(&l.home.join("Setlists")).into_iter().filter(|f| is_file(f) && f.extension().is_some_and(|x| x == "json") && !hidden(f)).collect();
        for file in old {
            let converted = read_bounded(&file, 1024 * 1024).and_then(|text| setlist_from_version_1(&text)).and_then(|mut s| {
                s.info.id = random_id();
                s.info.revision = random_id();
                write_setlist(&l.new_folder(&s.info.name, "setlist")?, s, &l.types)?;
                std::fs::remove_file(&file).map_err(|e| e.to_string())
            });
            if let Err(e) = converted {
                eprintln!("oscairn: the setlist {} was not converted: {e}", file.display());
            }
        }
        l.rescan();
        l.forget_orphans();
        Ok(l)
    }

    pub fn home(&self) -> &Path {
        &self.home
    }
    pub fn performances(&self) -> PathBuf {
        self.home.join("Performances")
    }
    /// Installed libraries (RFC 0021): each in its own folder here, named by its ID.
    pub fn libraries(&self) -> &Path {
        &self.libraries
    }
    pub fn installed(&self) -> Vec<InstalledLibrary> {
        self.installed.clone()
    }

    pub fn installed_owns(&self, t: &ItemType) -> bool {
        owner_installed(&self.installed, &self.installed_type_declarations, t)
    }
    pub fn items(&self) -> &[LibraryItem] {
        &self.items
    }
    /// Every indexed item, including copies that `items` lists once by ID (RFC 0052).
    pub fn all_items(&self) -> &[LibraryItem] {
        &self.all_items
    }
    /// Folders indexed in place (step 3), the user's choice, kept in the user file.
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    /// Takes in what extractors answered since the last rescan, rescanning when there is something.
    pub fn collect(&mut self) {
        if self.extraction.as_ref().is_some_and(|e| e.shared.fresh.swap(false, Ordering::SeqCst)) {
            self.rescan();
        }
    }

    pub fn rescan(&mut self) -> u32 {
        // What was read before, by path, with the time its file had: the index's rows at the first
        // rescan (step 5), the items listed since at the next.
        let mut cached: Rows = Rows::new();
        let index = match &mut self.index {
            Some(index) => {
                for item in self.all_items.drain(..) {
                    if let Some(&m) = index.modified.get(&item.path) {
                        cached.entry(item.path.clone()).or_insert((m, item));
                    }
                }
                index
            }
            None => {
                let index = self.index.insert(Index::new(self.cache.join("index.sqlite")));
                cached = index.load(&self.types);
                index
            }
        };
        self.items.clear();
        self.all_items.clear();
        let mut ids: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new(); // IDs listed, paths found
        let known_types = self.types.clone();
        let items = &mut self.items;
        let all_items = &mut self.all_items;
        // An item found: what was read before when its file has the same time, else read now and
        // kept in the index. Its place in items, or none.
        let mut found = |items: &mut Vec<LibraryItem>, all_items: &mut Vec<LibraryItem>, index: &mut Index, path: &str, modified: i64, kind: &str, known_types: &[ItemType], library: &str, read: &mut dyn FnMut() -> Option<LibraryItem>| -> Option<usize> {
            seen.insert(path.to_owned());
            let (item, fresh) = match cached.remove(path) {
                Some((m, item)) if m == modified && item.kind == kind => {
                    let mut item = item;
                    let mut fresh = false;
                    if let Some(t) = item_type(known_types, kind).filter(|t| t.indexed()) {
                        item.read_only = false; // reset in case a dormant item's declaring package arrived
                        let metadata = (|| -> Option<()> {
                            let manifest = Path::new(&item.path).join(&t.document);
                            let migrated = item.version == 0 || item.fits == "?";
                            if migrated {
                                let info = read_info_file(&manifest, &t.format, known_types).ok()?;
                                item.version = info.version;
                                item.fits = info.fits;
                            }
                            // A manifest timestamp does not cover auxiliary files in the item folder.
                            let hash = managed_content_hash_file(&manifest).ok()?;
                            if item.hash != hash {
                                item.hash = hash;
                                fresh = true;
                            }
                            if migrated {
                                fresh = true; // fill the fields a v1 row did not have, keeping its other metadata
                            }
                            Some(())
                        })();
                        metadata?;
                    }
                    (Some(item), fresh)
                }
                _ => (read(), true),
            };
            let mut item = item?;
            item.library = library.to_owned();
            let first = ids.insert(item.id.clone());
            if fresh {
                index.put(&item, modified);
            }
            all_items.push(item); // the complete index, including duplicate IDs
            if !first {
                return None; // `items` keeps the first copy by ID
            }
            items.push(all_items.last().cloned()?);
            Some(items.len() - 1)
        };
        // The user's own folders, then each installed library's, its items locked: one per type
        // the library indexes (RFC 0023).
        let types: Vec<ItemType> = self.types.iter().filter(|t| t.indexed()).cloned().collect();
        let mut folders: Vec<(PathBuf, &ItemType, String)> = types.iter().map(|t| (self.home.join(&t.folder), t, String::new())).collect();
        self.installed.clear();
        self.installed_type_declarations.clear();
        let type_hashes = type_manifest_hashes(&self.home, &self.types);
        // The installed libraries, the newest first: an item whose ID two installed libraries hold
        // is listed once, its first copy before the folders in the scan, so this order's first is
        // the newest installed, and it wins. A user's own item was listed above and keeps its place.
        struct DormantEntry {
            kind: String,
            id: String,
            name: String,
            path: String,
        }
        let mut listed: Vec<(PathBuf, String, String, Vec<DormantEntry>)> = Vec::new(); // folder, its ID, its name, dormant items
        if is_dir(&self.libraries) {
            for entry in entries(&self.libraries) {
                if !real_dir(&entry) || hidden(&entry) {
                    continue;
                }
                let Ok(doc) = read_regular_bounded(&entry.join("library.json"), MAX_MANIFEST) else { continue };
                let doc = parse(&doc);
                let (Ok(id), Ok(name)) = (str(doc.as_ref().and_then(|d| d.member("id"))), str(doc.as_ref().and_then(|d| d.member("name")))) else {
                    continue; // a damaged library: install it again
                };
                if id != name_of(&entry) {
                    continue; // not where it was installed
                }
                let mut dormant = Vec::new();
                if let Some(Value::Array(list)) = doc.as_ref().and_then(|d| d.member("items")) {
                    for e in list {
                        let (Ok(kind), Ok(item_id), Ok(rel)) = (str(e.member("kind")), str(e.member("id")), str(e.member("path"))) else {
                            continue;
                        };
                        let item_name = str(e.member("name")).unwrap_or_default();
                        if !kind.is_empty() && !item_id.is_empty() && !rel.is_empty() && item_type(&self.types, &kind).is_none() {
                            dormant.push(DormantEntry { kind, id: item_id, name: item_name, path: rel });
                        }
                    }
                }
                record_type_declarations(doc.as_ref(), &id, &self.types, &type_hashes, &mut self.installed_type_declarations);
                listed.push((entry, id, name, dormant));
            }
        }
        let written = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        listed.sort_by_key(|l| std::cmp::Reverse(written(&l.0)));
        for (folder, id, name, _) in &listed {
            self.installed.push(InstalledLibrary { id: id.clone(), name: name.clone(), items: 0 });
            for t in &types {
                folders.push((folder.join(&t.folder), t, id.clone()));
            }
        }
        for (folder, t, library) in &folders {
            if !is_dir(folder) {
                continue;
            }
            if library.is_empty() {
                restore_set_aside(folder);
            }
            for entry in entries(folder) {
                let manifest = entry.join(&t.document);
                // Hidden folders are a save in progress or one left by a crash.
                if !is_dir(&entry) || hidden(&entry) || !is_file(&manifest) {
                    continue;
                }
                let Some(modified) = stamp(&manifest) else { continue };
                let path = entry.to_string_lossy().into_owned();
                let mut read = || {
                    // not one the library can show; it stays on disk
                    let info = read_info_file(&manifest, &t.format, &self.types).ok()?;
                    let hash = managed_content_hash_file(&manifest).ok()?;
                    Some(LibraryItem {
                        kind: t.kind().to_owned(),
                        id: info.id,
                        name: info.name,
                        description: info.description,
                        tags: info.tags,
                        color: info.color,
                        revision: info.revision,
                        hash,
                        version: info.version,
                        path: path.clone(),
                        origin: info.origin,
                        fits: info.fits,
                        ..LibraryItem::default()
                    })
                };
                let Some(_at) = found(items, all_items, index, &path, modified, t.kind(), &known_types, library, &mut read) else { continue };
                for l in self.installed.iter_mut().filter(|l| &l.id == library) {
                    l.items += 1;
                }
            }
        }
        // RFC 0052: dormant items in installed libraries whose type is not installed yet.
        // Listed read-only so the user sees what the package brought; activate with no reinstall when the type arrives.
        for (folder, library, _lib_name, dormant) in &listed {
            for d in dormant {
                // Items/<kind>/<name> (#775): one folder, never one that climbs out.
                if d.kind.starts_with('.') || d.kind.contains(['/', '\\']) {
                    continue;
                }
                let Some(leaf) = d.path.strip_prefix("Items/").and_then(|r| r.strip_prefix(d.kind.as_str())).and_then(|r| r.strip_prefix('/')) else { continue };
                if leaf.is_empty() || leaf.starts_with('.') || leaf.contains(['/', '\\']) {
                    continue;
                }
                let item_folder = folder.join(&d.path);
                let Some(manifest) = dormant_document(&item_folder, &d.id) else { continue };
                let Some(modified) = stamp(&manifest) else { continue };
                let path = item_folder.to_string_lossy().into_owned();
                let mut read = || {
                    let info = read_dormant_info_file(&manifest).ok()?;
                    let hash = managed_content_hash_file(&manifest).ok()?;
                    Some(LibraryItem {
                        kind: d.kind.clone(),
                        id: info.id,
                        name: if info.name.is_empty() { d.name.clone() } else { info.name },
                        description: info.description,
                        tags: info.tags,
                        color: info.color,
                        revision: info.revision,
                        hash,
                        version: info.version,
                        path: path.clone(),
                        origin: info.origin,
                        fits: info.fits,
                        read_only: true,
                        ..LibraryItem::default()
                    })
                };
                let Some(at) = found(items, all_items, index, &path, modified, &d.kind, &known_types, library, &mut read) else { continue };
                if let Some(it) = items.get_mut(at) {
                    it.read_only = true;
                }
                for l in self.installed.iter_mut().filter(|l| &l.id == library) {
                    l.items += 1;
                }
            }
        }
        // RFC 0023 step 3 & RFC 0052: a type whose package is not installed here, or a dormant item
        // whose type is not known yet, is listed read-only.
        let installed = &self.installed;
        let declarations = &self.installed_type_declarations;
        let orphan = |t: &ItemType| !t.owner.is_empty() && !owner_installed(installed, declarations, t);
        for item in all_items.iter_mut() {
            let t = self.types.iter().find(|x| x.kind() == item.kind);
            if t.is_none_or(orphan) {
                item.read_only = true;
            }
        }
        for item in items.iter_mut() {
            let t = self.types.iter().find(|x| x.kind() == item.kind);
            if t.is_none_or(orphan) {
                item.read_only = true;
            }
        }
        // Items in place: files of the in-place types in the folders the user chose, by name and
        // identity, never moved or changed. A payload identity is the extractor's (step 4); with
        // none, or none that answers, the path's.
        let mut walked = 0usize;
        let policy = oscairn_engine_core::placement_policy().scan;
        let (helper, extraction) = (if self.scan.is_empty() { &policy } else { &self.scan }, &mut self.extraction);
        for t in self.types.iter().filter(|t| t.in_place()) {
            for root in &self.folders {
                walk(Path::new(root), &mut walked, &mut |file| {
                    let extension = file.extension().map(|x| lower(&format!(".{}", x.to_string_lossy()))).unwrap_or_default();
                    if !t.extensions.contains(&extension) {
                        return;
                    }
                    let path = file.to_string_lossy().into_owned();
                    let Some(modified) = stamp(file) else { return };
                    let mut read = || {
                        let mut item = LibraryItem { kind: t.kind().to_owned(), name: file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), path: path.clone(), ..LibraryItem::default() };
                        if !t.extractor.is_empty() && !helper.is_empty() {
                            // Its extractor reads it off this thread (step 4); it is listed once that answers.
                            let e = extraction.get_or_insert_with(|| Extraction::new(helper.clone()));
                            let Some(done) = e.take(&path, modified) else {
                                e.add(Job { path: path.clone(), modified, t: t.clone() });
                                return None;
                            };
                            item.id = done.id;
                            item.fields = done.fields;
                        } else {
                            item.id = if t.identity == "content" { sha256_file(file).ok()? } else { sha256(path.as_bytes()) };
                        }
                        Some(item)
                    };
                    if let Some(at) = found(items, all_items, index, &path, modified, t.kind(), &known_types, "", &mut read) {
                        if let Some(item) = items.get_mut(at) {
                            item.in_place = true;
                            item.read_only = true;
                        }
                    }
                });
            }
        }
        // Rows of files gone, or no longer listed, leave the index.
        index.keep(&seen);
        // Favorites and recents of items that went stay in the user file, for when they return.
        let n = items.len() as u32;
        self.publish();
        n
    }
    /// Publishes to `listing` at every rescan from now on, and now.
    pub fn publish_to(&mut self, listing: &'static ItemListing) {
        self.listing = Some(listing);
        self.publish();
    }
    fn publish(&self) {
        if let Some(listing) = self.listing.filter(|l| !l.closed.load(Ordering::SeqCst)) {
            *lock(&listing.listed) = Some(Arc::new((self.types.clone(), self.all_items.clone())));
        }
    }

    pub fn query(&self, q: &LibraryQuery) -> LibraryResult {
        let text = lower(&q.text);
        // the types asked for, by kind (RFC 0023)
        let kinds: Vec<String> = q.types.iter().map(|t| item_type(&self.types, t).map_or(t.clone(), |x| x.kind().to_owned())).collect();
        let favorites: HashSet<&String> = self.favorites.iter().collect();
        let mut recent: HashMap<&String, u32> = HashMap::new();
        for (i, id) in self.recent.iter().enumerate() {
            recent.entry(id).or_insert(i as u32 + 1);
        }
        let source = if q.source == "mine" { "" } else { q.source.as_str() };
        // Matches by reference, with what they are sorted by; only those returned are copied (step 5).
        let mut found: Vec<(&LibraryItem, u32, String)> = Vec::new();
        let (mut sources, mut type_tags) = (BTreeSet::new(), BTreeSet::new());
        for item in &self.items {
            if (!q.kind.is_empty() && item.kind != q.kind)
                || (!kinds.is_empty() && !kinds.contains(&item.kind))
                || (q.max_version != 0 && item.version > q.max_version)
                || q.fits.as_ref().is_some_and(|(field, value)| !super::info::item_fits(&item.fits, field, *value))
            {
                continue;
            }
            sources.insert(if item.library.is_empty() { "mine" } else { item.library.as_str() });
            type_tags.extend(&item.tags);
            let rank = recent.get(&item.id).copied().unwrap_or(0);
            // Every chosen tag (AND), the text in its name, tags or description, and the toggles.
            if !q.tags.iter().all(|t| item.tags.contains(t))
                || (q.favorites && !favorites.contains(&item.id))
                || (!q.id.is_empty() && item.id != q.id)
                || (!q.source.is_empty() && item.library != source)
                || (q.recent && rank == 0)
            {
                continue;
            }
            if !text.is_empty() {
                let mut hay = lower(&format!("{} {}", item.name, item.description));
                for t in &item.tags {
                    hay.push(' ');
                    hay.push_str(&lower(t));
                }
                if !hay.contains(&text) {
                    continue;
                }
            }
            found.push((item, rank, String::new()));
        }
        let mut counts: BTreeMap<String, u32> = BTreeMap::new();
        for (item, ..) in &found {
            for t in item.tags.iter().filter(|t| !self.hidden_tags.contains(t)) {
                *counts.entry(t.clone()).or_insert(0) += 1;
            }
        }
        let mut result = LibraryResult {
            tags: counts.into_iter().collect(),
            tag_colors: self.tag_colors.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            hidden_tags: self.hidden_tags.clone(),
            total: found.len() as u32,
            sources: sources.into_iter().map(str::to_owned).collect(),
            type_tags: type_tags.into_iter().filter(|t| !self.hidden_tags.contains(t)).cloned().collect(),
            items: Vec::new(),
        };
        // Recent first when asked for, else by name.
        if q.recent {
            found.sort_by_key(|m| m.1);
        } else {
            for m in &mut found {
                m.2 = lower(&m.0.name);
            }
            found.sort_by(|a, b| a.2.cmp(&b.2));
        }
        for (item, rank, _) in found.into_iter().take(q.limit as usize) {
            let mut item = item.clone();
            item.favorite = favorites.contains(&item.id);
            item.recent = rank;
            result.items.push(item);
        }
        result
    }

    pub fn find(&self, id: &str) -> Option<&LibraryItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn set_favorite(&mut self, id: &str, favorite: bool) -> Result<(), String> {
        if self.find(id).is_none() {
            return Err("no such library item".into());
        }
        self.favorites.retain(|f| f != id);
        if favorite {
            self.favorites.push(id.to_owned());
        }
        self.write_user()
    }

    /// A tag as the user sees it: hidden from the tag list, and its color ("#rrggbb", empty for none).
    pub fn set_tag(&mut self, tag: &str, hidden: bool, color: &str) -> Result<(), String> {
        if tag.is_empty() || tag.len() > MAX_TAG || tag.contains('\0') {
            return Err("invalid tag".into());
        }
        if !valid_color(color) {
            return Err("a tag's color is #rrggbb, or empty for none".into());
        }
        self.hidden_tags.retain(|t| t != tag);
        if hidden {
            self.hidden_tags.push(tag.to_owned());
        }
        if color.is_empty() {
            self.tag_colors.remove(tag);
        } else {
            self.tag_colors.insert(tag.to_owned(), color.to_owned());
        }
        self.write_user()
    }

    /// Most recent first; at most 50 kept.
    pub fn used(&mut self, id: &str) -> Result<(), String> {
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_owned());
        self.recent.truncate(MAX_RECENT);
        self.write_user()
    }

    /// A folder for a new item of a type the library indexes (its kind or ID) named `name`, its
    /// name made safe and unique.
    pub fn new_folder(&self, name: &str, kind: &str) -> Result<PathBuf, String> {
        let mut safe: String = name.bytes().map(|c| if c.is_ascii_alphanumeric() || c == b' ' || c == b'-' || c == b'_' { char::from(c) } else { '_' }).collect();
        // The document keeps the full name; the folder's is cut (all ASCII now) so a path stays within Windows' MAX_PATH.
        safe.truncate(64);
        safe.truncate(safe.trim_end_matches(' ').len());
        let t = item_type(&self.types, kind).filter(|t| t.indexed()).ok_or_else(|| format!("no item type {kind} keeps folders in the library"))?;
        if safe.is_empty() {
            safe = t.name.clone();
        }
        if reserved_name(&safe) {
            safe.push('_');
        }
        let root = self.home.join(&t.folder);
        // Names that differ only in case are one folder on Windows and macOS: taken everywhere, so a library moves between
        // them (RFC 0041). A dangling link counts as taken: an install's cleanup would remove it.
        let there: BTreeSet<String> = std::fs::read_dir(&root).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_ascii_lowercase()).collect()).unwrap_or_default();
        let mut name = format!("{safe}{}", t.suffix);
        let mut n = 2;
        while there.contains(&name.to_ascii_lowercase()) || std::fs::symlink_metadata(root.join(&name)).is_ok() {
            name = format!("{safe} {n}{}", t.suffix);
            n += 1;
        }
        Ok(root.join(name))
    }

    fn read_user(&mut self) {
        let read = || -> Result<_, String> {
            let doc = parse(&read_bounded(&self.cache.join("user.json"), MAX_FILE)?);
            let d = doc.as_ref();
            let favorites = strings(d.and_then(|d| d.member("favorites")))?;
            let recent = strings(d.and_then(|d| d.member("recent")))?;
            let hidden = strings(d.and_then(|d| d.member("hiddenTags")))?;
            let mut colors = BTreeMap::new();
            if let Some(Value::Object(members)) = d.and_then(|d| d.member("tagColors")) {
                for (tag, v) in members {
                    let color = str(Some(v))?;
                    if valid_color(&color) && !color.is_empty() {
                        colors.insert(tag.clone(), color);
                    }
                }
            }
            // absent in files written before step 3
            let folders = match d.and_then(|d| d.member("folders")) {
                Some(f) => strings(Some(f))?,
                None => Vec::new(),
            };
            Ok((favorites, recent, hidden, colors, folders))
        };
        // none yet, or not readable: none, the file kept aside as the next change writes over it
        (self.favorites, self.recent, self.hidden_tags, self.tag_colors, self.folders) = read().unwrap_or_else(|_| {
            let mut aside = self.cache.join("user.damaged.json");
            let mut n = 2;
            while std::fs::symlink_metadata(&aside).is_ok() {
                aside = self.cache.join(format!("user.damaged {n}.json"));
                n += 1;
            }
            let _ = std::fs::rename(self.cache.join("user.json"), aside);
            Default::default()
        });
    }

    fn write_user(&self) -> Result<(), String> {
        let colors: Vec<String> = self.tag_colors.iter().map(|(t, c)| format!("{}:{}", quote(t), quote(c))).collect();
        let text = format!(
            "{{\"favorites\":{},\"recent\":{},\"hiddenTags\":{},\"tagColors\":{{{}}},\"folders\":{}}}\n",
            list(&self.favorites),
            list(&self.recent),
            list(&self.hidden_tags),
            colors.join(","),
            list(&self.folders)
        );
        if text.len() as u64 > MAX_FILE {
            return Err("too many favorites, tags and folders to keep".to_owned()); // read_user would not take it back
        }
        super::write_atomically(&self.cache.join("user.json"), &text)
    }

    pub(crate) fn type_file(&self, t: &ItemType) -> PathBuf {
        self.home.join("Types").join(&t.owner).join(format!("{}.json", t.id))
    }

    /// A type a package declares (RFC 0023 step 3), kept as Types/<package ID>/<type ID>.json and
    /// known from now on.
    pub fn install_type(&mut self, t: ItemType, manifest: &[u8]) -> Result<(), String> {
        super::write_atomically_bytes(&self.type_file(&t), manifest)?;
        remove_item_type(&mut self.types, &t.id); // a new version of it from the same package
        add_item_type(&mut self.types, t)
    }

    /// Forgets each type whose package is not installed and that has no items left: at the start,
    /// and after an item is deleted or a library uninstalled.
    pub fn forget_orphans(&mut self) {
        // Not at every rescan: an install rescans after placing its types and before its items.
        // A handler's items are in its store, not the index: the asset store's samples/ or
        // waveforms/, held while anything but its lock is there.
        let stored = |t: &ItemType| !t.handler.is_empty() && entries(&self.home.join("assets").join(format!("{}s", t.handler))).iter().any(|f| !hidden(f));
        let gone: Vec<ItemType> = self
            .types
            .iter()
            .filter(|t| !t.owner.is_empty() && !owner_installed(&self.installed, &self.installed_type_declarations, t) && !self.all_items.iter().any(|i| i.kind == t.kind()) && !stored(t))
            .cloned()
            .collect();
        for t in gone {
            let owner = self.home.join("Types").join(&t.owner);
            let _ = std::fs::remove_file(owner.join(format!("{}.json", t.id)));
            let _ = std::fs::remove_dir(owner); // when empty
            remove_item_type(&mut self.types, &t.id);
        }
    }

    /// Adds a folder indexed in place; refuses one that is not a folder.
    pub fn add_folder(&mut self, folder: &str) -> Result<(), String> {
        let path = std::fs::canonicalize(folder).ok().filter(|p| is_dir(p)).ok_or_else(|| format!("not a folder: {folder}"))?;
        // std::filesystem::canonical gives a path without the verbatim prefix Rust's has.
        let path = super::written(&path).to_string_lossy().into_owned();
        if self.folders.contains(&path) {
            return Ok(());
        }
        self.folders.push(path);
        self.write_user()?;
        self.rescan();
        Ok(())
    }

    pub fn remove_folder(&mut self, folder: &str) -> Result<(), String> {
        let before = self.folders.len();
        self.folders.retain(|f| f != folder);
        if self.folders.len() == before {
            return Err(format!("not a folder the library indexes: {folder}"));
        }
        self.write_user()?;
        self.rescan();
        Ok(())
    }
}

/// recursive_directory_iterator's walk with skip_permission_denied: each entry, a folder before
/// what it holds; hidden names skipped (and not entered), links not followed; `visit` given each
/// regular file. Any error but a folder it may not read ends the walk; past MAX_IN_PLACE entries
/// walked (`walked` counts across calls) the walk ends.
fn walk(root: &Path, walked: &mut usize, visit: &mut dyn FnMut(&Path)) -> bool {
    let list = match std::fs::read_dir(root) {
        Ok(list) => list,
        Err(e) => return e.kind() == std::io::ErrorKind::PermissionDenied,
    };
    for entry in list {
        let Ok(entry) = entry else { return false };
        *walked += 1;
        if *walked > MAX_IN_PLACE {
            return false;
        }
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { return false };
        if hidden(&path) {
            continue;
        }
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if !walk(&path, walked, visit) {
                return false;
            }
        } else if kind.is_file() {
            visit(&path);
        }
    }
    true
}

/// In an install's staging folder while the install is not whole: what to take back (session/install_undo.rs).
pub(crate) const UNDO_LIST: &str = "undo.jsonl";

/// Folders an install, export or move left in `home` (".install-<pid>-...", ".export-", ".move-")
/// by a process that is gone are removed, and those of another form older than a day; one of a
/// process still running never, nor one whose undo list still needs its copies (session/install_undo.rs). Only real folders directly in `home`; links are not followed.
/// And the package downloads (".download", RFC 0050) nothing has been added to for 7 days.
pub fn remove_stale_staging(home: &Path) {
    let downloads = home.join(".download");
    if std::fs::metadata(&downloads).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(7 * 24 * 3600))) {
        let _ = std::fs::remove_dir_all(&downloads);
    }
    let day_ago = SystemTime::now().checked_sub(Duration::from_secs(24 * 3600));
    for entry in entries(home) {
        let name = name_of(&entry);
        let prefix = [".install-", ".export-", ".move-"].iter().find(|p| name.starts_with(*p)).map_or(0, |p| p.len());
        if prefix == 0 {
            continue;
        }
        // a real folder, never a link's target
        if !std::fs::symlink_metadata(&entry).is_ok_and(|m| m.is_dir()) || entry.join(UNDO_LIST).exists() {
            continue;
        }
        // stagingFolder's: its process's ID. Any other form (an older build's): only once over a day old.
        let rest = name.get(prefix..).unwrap_or_default();
        let digits = rest.find('-').and_then(|dash| rest.get(..dash)).unwrap_or_default();
        let stale = if !digits.is_empty() && digits.len() <= 9 && digits.bytes().all(|c| c.is_ascii_digit()) {
            let pid: u32 = digits.parse().unwrap_or(0);
            pid != std::process::id() && crate::sys::process_gone(pid)
        } else {
            let written = std::fs::metadata(&entry).and_then(|m| m.modified()).ok();
            matches!((written, day_ago), (Some(w), Some(d)) if w < d)
        };
        if stale {
            let _ = std::fs::remove_dir_all(&entry);
        }
    }
}

/// A name Windows keeps for a device, whatever follows its first dot: `CON`, `nul.txt`, `COM1`.
pub(crate) fn reserved_name(component: &str) -> bool {
    let upper = component.split('.').next().unwrap_or(component).to_ascii_uppercase();
    let numbered = |device: &str| upper.strip_prefix(device).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// A new folder name in the data folder for an install's or export's unpacked files (`kind`
/// "install" or "export"): ".<kind>-<this process's ID>-<random>", nothing made yet. One number, as every character
/// counts under Windows' MAX_PATH: a staged file's path has two 64-digit names below it.
pub fn staging_folder(kind: &str) -> Result<PathBuf, String> {
    Ok(super::data_home()?.join(format!(".{kind}-{}-{}", std::process::id(), random())))
}

/// Whether the wall clock is known to be right (RFC 0035's time state): OSCAIRN_TIME says "known"
/// or "unknown" where a supervisor keeps the state; otherwise the clock is trusted unless it reads
/// before the floor.
pub fn time_known() -> bool {
    if let Some(state) = std::env::var_os("OSCAIRN_TIME").filter(|s| !s.is_empty()) {
        return state == "known";
    }
    // shortcut: the floor is this code's date (2026-11-01 UTC), not the image's build time and the
    // time last saved; the supervisor gives both once built (RFC 0035 step 6).
    SystemTime::now() >= SystemTime::UNIX_EPOCH + Duration::from_secs(1_793_491_200)
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::files::item_types::built_in;

    const RECORDINGS: &str = r#"{"format":"oscairn.type","version":1,"id":"org.example.recordings","name":"Recording","plural":"Recordings","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/org.example.recordings","identity":"payload","extractor":"audio","fields":[{"id":"length","name":"Length"}]}"#;

    /// A data folder with the recordings type installed, a folder of one .wav, and `helper` as the scan helper.
    fn listed_by(name: &str, helper: &str) -> Option<LibraryItem> {
        let home = std::env::temp_dir().join(format!("oscairn-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let put = |rel: &str, text: &str| {
            let f = home.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        };
        put("Types/org.example/recordings.json", RECORDINGS);
        put("Libraries/org.example/library.json", r#"{"id":"org.example","name":"Example"}"#);
        put("Rec/take.wav", "RIFF");
        put("helper", helper);
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home.join("helper"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut library = Library::new(&home, built_in(), &home.join("helper").display().to_string()).unwrap();
        library.add_folder(&home.join("Rec").display().to_string()).unwrap();
        assert!(library.items().is_empty(), "listed once its extractor answers, not before");
        let mut found = None;
        for _ in 0..500 {
            library.collect();
            if let Some(item) = library.items().first() {
                found = Some(item.clone());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(library);
        let _ = std::fs::remove_dir_all(&home);
        found
    }

    #[test]
    fn an_extractor_answer_lists_the_file_with_its_identity_and_fields() {
        let identity = "ab".repeat(32);
        let item = listed_by("answers", &format!("#!/bin/sh\n[ \"$1 $2\" = \"--extract audio\" ] || exit 3\necho '{{\"identity\":\"{identity}\",\"fields\":{{\"length\":\"3:20\",\"other\":\"x\"}}}}'\n")).expect("listed");
        assert_eq!((item.id.as_str(), item.fields.clone(), item.in_place, item.read_only), (identity.as_str(), vec![("length".to_owned(), "3:20".to_owned())], true, true));
    }

    #[test]
    fn an_extractor_that_fails_costs_the_file_its_fields_and_identity_only() {
        let item = listed_by("fails", "#!/bin/sh\necho oops >&2\nexit 1\n").expect("listed");
        assert_eq!((item.id, item.fields.len()), (sha256(item.path.as_bytes()), 0));
    }
}

#[cfg(test)]
mod folder_name_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::files::item_types::built_in;

    #[test]
    fn a_staging_folder_s_name_is_short_for_windows_paths() {
        let folder = staging_folder("install").unwrap();
        let random = name_of(&folder).strip_prefix(&format!(".install-{}-", std::process::id())).unwrap().to_owned();
        assert!((1..=10).contains(&random.len()) && random.bytes().all(|c| c.is_ascii_digit()), "{random}");
        assert_ne!(folder, staging_folder("install").unwrap(), "each its own");
    }

    #[test]
    fn a_new_folder_s_name_is_one_every_platform_can_hold() {
        let home = std::env::temp_dir().join(format!("oscairn-folder-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let library = Library::new(&home, built_in(), "").unwrap();
        let named = |name: &str| library.new_folder(name, "sound").unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let suffix = named("x").strip_prefix('x').unwrap().to_owned();
        for (name, folder) in [("CON", "CON_"), ("nul", "nul_"), ("Com7", "Com7_"), ("LPT1", "LPT1_"), ("Console", "Console"), ("COM", "COM"), ("COM0", "COM0"), ("Com77", "Com77")] {
            assert_eq!(named(name), format!("{folder}{suffix}"));
        }
        let made = library.new_folder("Warm Pad", "sound").unwrap();
        std::fs::create_dir_all(&made).unwrap();
        assert_eq!(named("warm PAD"), format!("warm PAD 2{suffix}"));
        std::fs::create_dir_all(made.with_file_name(format!("WARM pad 2{suffix}"))).unwrap();
        assert_eq!(named("warm PAD"), format!("warm PAD 3{suffix}"));
        drop(library);
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[cfg(test)]
mod bounded_read_tests {
    use super::read_at_most;

    #[test]
    fn a_read_past_the_limit_is_refused() {
        // A file that grew after its size was checked: the read itself stops past the limit.
        assert_eq!(read_at_most(&b"12345"[..], 5), Ok(b"12345".to_vec()));
        assert_eq!(read_at_most(&b"123456"[..], 5), Err(true));
    }
}

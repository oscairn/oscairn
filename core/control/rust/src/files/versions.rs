// SPDX-License-Identifier: AGPL-3.0-or-later
//! The file half of versions.cpp (RFC 0043), function by function: the plugin store's builds of a
//! version, the publisher's claim kept with a version, where a folder is inside the data folder,
//! and the moves' journals under Moves/ with the lock every move, undo, forget and settle holds,
//! and the settling of a swap or an undo cut short.

use super::data_home;
use super::repository::older;
use super::signing::{build_message, read_signatures, verify};
use crate::json::{self, quote, Value};
use oscairn_package::rules::{dotted_version, known_platform, platform, plugin_folder_name};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// A plugin at a version: its format ("clap" or "lv2"), ID and version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginVersion {
    pub format: String,
    pub id: String,
    pub version: String,
}

/// The publisher's claim that a version opens the state of older ones (RFC 0043).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionClaim {
    pub opens_state_from: String,
    pub sound_changes: String,
    pub key: String,
}

pub(crate) fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

pub(crate) fn elements(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// state_files::read with versions.cpp's 4 MiB: a regular file whole.
pub(crate) fn slurp(file: &Path) -> Result<Vec<u8>, String> {
    super::info::read_bounded(file, 4 * 1024 * 1024)
}

pub(crate) fn parse(s: &[u8]) -> Result<Value, String> {
    let not = || "its document is not valid JSON".to_owned();
    if json::preflight(s, 32).is_some() {
        return Err(not());
    }
    json::parse(s).ok_or_else(not)
}

/// The plugin store, as performance.cpp keeps it: Plugins/<format>/<id>@<version>/<platform>/<bundle>.
fn store_folder(format: &str, id: &str, version: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join("Plugins").join(format).join(plugin_folder_name(id, version)))
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().map_while(Result::ok).map(|e| e.path()).collect()
}

/// Each platform's build of the plugin at that version in the store: the first bundle in its folder.
pub fn stored_builds(format: &str, id: &str, version: &str) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut out = BTreeMap::new();
    let suffix = if format == "lv2" { "lv2" } else { "clap" };
    for p in entries(&store_folder(format, id, version)?) {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !p.is_dir() || !known_platform(&name) {
            continue;
        }
        if let Some(b) = entries(&p).into_iter().find(|b| b.extension().is_some_and(|x| x == suffix)) {
            out.insert(name, b);
        }
    }
    Ok(out)
}

/// Whether `key` signed this build of the plugin: a signature in <build>.sig over its message.
fn signed_by(key: &str, build: &Path, format: &str, id: &str, version: &str, platform: &str, digest: &dyn Fn(&Path) -> String) -> bool {
    let digest = digest(build);
    if digest.is_empty() {
        return false;
    }
    let message = build_message(format, id, version, platform, &digest);
    let mut sig = build.as_os_str().to_owned();
    sig.push(".sig");
    read_signatures(Path::new(&sig)).is_ok_and(|list| list.iter().any(|s| s.key == key && verify(s, &message)))
}

/// The publisher's claim kept with `to` in the store, honored only for a move from a version it
/// covers, both dotted numbers, by a key `trusted` holds, that signed `to`'s build here and an
/// installed build of the old version.
pub fn claim_for(p: &PluginVersion, to: &str, trusted: &BTreeSet<String>) -> Result<Option<VersionClaim>, String> {
    let digest = |build: &Path| oscairn_package::write::bundle_digest(build).unwrap_or_default();
    claim_with(p, to, trusted, false, &digest)
}

/// `claim_for`, a build's digest from `digest` (empty when it cannot be read). With `absent`, the claim also holds when no
/// build of the old version is here to compare signers with (#893: the version a sound names is gone or never was here):
/// the key is one the user trusts for plugins and signed the build of `to` they installed. A build of the old version that
/// is here must still be that key's.
pub(crate) fn claim_with(
    p: &PluginVersion,
    to: &str,
    trusted: &BTreeSet<String>,
    absent: bool,
    digest: &dyn Fn(&Path) -> String,
) -> Result<Option<VersionClaim>, String> {
    let Ok(doc) = store_folder(&p.format, &p.id, to).and_then(|f| slurp(&f.join("plugin.json"))).and_then(|b| parse(&b)) else { return Ok(None) };
    let c = VersionClaim {
        opens_state_from: text(doc.member("opensStateFrom")),
        sound_changes: text(doc.member("soundChanges")),
        key: text(doc.member("claimKey")),
    };
    if c.opens_state_from.is_empty()
        || c.key.is_empty()
        || !trusted.contains(&c.key)
        || !dotted_version(&p.version)
        || !dotted_version(to)
        || older(&p.version, &c.opens_state_from)
    {
        return Ok(None);
    }
    let here = stored_builds(&p.format, &p.id, to)?;
    let this = platform();
    match here.get(&this) {
        Some(build) if signed_by(&c.key, build, &p.format, &p.id, to, &this, digest) => {}
        _ => return Ok(None),
    }
    let old = stored_builds(&p.format, &p.id, &p.version)?;
    if absent && old.is_empty() {
        return Ok(Some(c));
    }
    for (for_platform, build) in old {
        if signed_by(&c.key, &build, &p.format, &p.id, &p.version, &for_platform, digest) {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

// ---- paths as std::filesystem has them: weakly_canonical and lexically_relative

/// A path's elements as std::filesystem iterates them: the root, then each name, "." and ".."
/// kept, an empty one for a separator at the end.
fn elements_of(p: &Path) -> Vec<String> {
    let s = p.to_string_lossy();
    let separator = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let mut out = Vec::new();
    let mut rest: &str = &s;
    if rest.starts_with(separator) {
        out.push("/".to_owned());
        rest = rest.trim_start_matches(separator);
    }
    let mut pieces: Vec<&str> = rest.split(separator).filter(|e| !e.is_empty()).collect();
    if rest.ends_with(separator) && !pieces.is_empty() {
        pieces.push("");
    }
    out.extend(pieces.into_iter().map(str::to_owned));
    out
}

/// std::filesystem's has_root_path: joined to a folder it can leave it. On Windows that is more than an
/// absolute path: "/a" and "C:a" are not absolute there.
fn rooted(p: &Path) -> bool {
    use std::path::Component;
    matches!(p.components().next(), Some(Component::Prefix(_) | Component::RootDir))
}

/// std::filesystem's lexically_normal: "." gone, "name/.." gone, ".." at the root gone.
fn lexically_normal(p: &Path) -> PathBuf {
    let mut out: Vec<String> = Vec::new();
    let all = elements_of(p);
    let last = all.len();
    for (n, e) in all.into_iter().enumerate() {
        match e.as_str() {
            "." => {
                if n + 1 == last {
                    out.push(String::new());
                }
            }
            ".." => match out.last().map(String::as_str) {
                Some("/") => {}
                Some(x) if x != ".." && !x.is_empty() => {
                    out.pop();
                    if n + 1 == last {
                        out.push(String::new());
                    }
                }
                _ => out.push(e),
            },
            _ => out.push(e),
        }
    }
    // A trailing empty name after "/" alone, or with nothing before it, says nothing.
    if out.last().is_some_and(String::is_empty) && out.len() >= 2 && out.get(out.len() - 2).is_some_and(|x| x == "..") {
        out.pop();
    }
    join(&out)
}

fn join(elements: &[String]) -> PathBuf {
    let mut s = String::new();
    for (n, e) in elements.iter().enumerate() {
        if e == "/" {
            s.push('/');
            continue;
        }
        if n > 0 && !s.ends_with('/') {
            s.push('/');
        }
        s.push_str(e);
    }
    if s.is_empty() && !elements.is_empty() {
        s.push('.');
    }
    PathBuf::from(s)
}

/// std::filesystem's weakly_canonical: the longest leading part that exists made canonical, the
/// rest put after it, then normal. As libc++ does it: from the whole path back, a part that is not
/// there (or under a file) skipped; none when a part's status cannot be known (a folder that cannot
/// be searched, a loop of links) or the existing part cannot be made canonical.
fn weakly_canonical(p: &Path) -> Option<PathBuf> {
    // On Windows without the extended-length prefix, which does not survive being taken apart and joined with "/".
    let plain;
    let p = if cfg!(windows) {
        plain = PathBuf::from(super::plain_path(&p.to_string_lossy()));
        &plain
    } else {
        p
    };
    let all = elements_of(p);
    let mut existing = all.len();
    loop {
        if existing == 0 {
            return Some(lexically_normal(p));
        }
        let head = join(all.get(..existing).unwrap_or_default());
        match std::fs::metadata(&head) {
            Ok(_) => {
                let mut out = std::fs::canonicalize(&head).ok()?.to_string_lossy().into_owned();
                for e in all.get(existing..).unwrap_or_default() {
                    out.push('/');
                    out.push_str(e);
                }
                return Some(lexically_normal(Path::new(&out)));
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => existing -= 1,
            Err(_) => return None,
        }
    }
}

/// std::filesystem's lexically_relative: `p` from `base`, empty when it cannot be said.
fn lexically_relative(p: &Path, base: &Path) -> PathBuf {
    let (a, b) = (elements_of(p), elements_of(base));
    if a.first().is_some_and(|x| x == "/") != b.first().is_some_and(|x| x == "/") {
        return PathBuf::new();
    }
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if same == a.len() && same == b.len() {
        return PathBuf::from(".");
    }
    let mut n: i64 = 0;
    for e in b.get(same..).unwrap_or_default() {
        match e.as_str() {
            ".." => n -= 1,
            "." | "" => {}
            _ => n += 1,
        }
    }
    let rest = a.get(same..).unwrap_or_default();
    if n < 0 {
        return PathBuf::new();
    }
    if n == 0 && rest.first().is_none_or(String::is_empty) {
        return PathBuf::from(".");
    }
    let mut out: Vec<String> = std::iter::repeat_n("..".to_owned(), n as usize).collect();
    out.extend(rest.iter().cloned());
    join(&out)
}

/// A folder relative to the data folder, with forward slashes; empty when it is not inside it.
pub fn inside_data(folder: &Path) -> String {
    let Ok(home) = data_home() else { return String::new() };
    let (Some(folder), Some(home)) = (weakly_canonical(folder), weakly_canonical(&home)) else { return String::new() };
    let relative = lexically_relative(&folder, &home);
    let first = elements_of(&relative).into_iter().next();
    if relative.as_os_str().is_empty() || first.as_deref() == Some("..") || relative.is_absolute() {
        return String::new();
    }
    relative.to_string_lossy().replace('\\', "/")
}

// ---- the moves' journals

pub(crate) fn moves_folder() -> Result<PathBuf, String> {
    Ok(data_home()?.join("Moves"))
}

static JOURNAL: Mutex<()> = Mutex::new(());

/// The data folder's .moves.lock, held exclusively for a move, undo, forget or settle, across
/// processes; one that cannot have it does nothing. One at a time in this process too.
pub struct MovesLock {
    file: Option<std::fs::File>,
    _guard: MutexGuard<'static, ()>,
}

impl MovesLock {
    pub fn new() -> Result<MovesLock, String> {
        let guard = JOURNAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut open = std::fs::OpenOptions::new();
        open.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let file = open.open(data_home()?.join(".moves.lock")).ok().filter(|f| f.try_lock().is_ok());
        Ok(MovesLock { file, _guard: guard })
    }
    pub fn held(&self) -> bool {
        self.file.is_some()
    }
    pub fn require(&self) -> Result<(), String> {
        if self.file.is_none() {
            return Err("another process is moving or undoing items in this data folder; try again when it is done".into());
        }
        Ok(())
    }
}

/// std::filesystem::rename's filesystem_error, as the C++ library this platform builds with words it:
/// libc++ (macOS) quotes the paths, libstdc++ does not.
pub(crate) fn rename_error(from: &Path, to: &Path, e: &std::io::Error) -> String {
    let text = e.to_string();
    let why = text.rsplit_once(" (os error ").map_or(text.as_str(), |(w, _)| w);
    if cfg!(target_os = "macos") {
        format!("filesystem error: in rename: {why} [\"{}\"] [\"{}\"]", from.display(), to.display())
    } else {
        format!("filesystem error: cannot rename: {why} [{}] [{}]", from.display(), to.display())
    }
}

/// What `sync_path` flushed, by the name it had then: the tests' only sight of it, as nothing else shows a flush.
#[cfg(test)]
static SYNCED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// What was flushed of `at` and all in it, in order.
#[cfg(test)]
pub(crate) fn flushed(at: &Path) -> Vec<PathBuf> {
    SYNCED.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|p| p.starts_with(at)).cloned().collect()
}

pub(crate) fn sync_path(p: &Path) {
    #[cfg(test)]
    SYNCED.lock().unwrap_or_else(|e| e.into_inner()).push(p.to_owned());
    let _ = std::fs::File::open(p).and_then(|f| f.sync_all());
}

/// A folder just written and all it holds, on the drive, and its name in its parent.
pub(crate) fn sync_tree(folder: &Path) {
    fn down(folder: &Path) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => down(&entry.path()),
                Ok(t) if t.is_file() => sync_path(&entry.path()),
                _ => {}
            }
        }
        sync_path(folder);
    }
    down(folder);
    sync_path(folder.parent().unwrap_or(Path::new("")));
}

/// The item just saved as `fresh` in the place of `folder`'s, which waits as `old` until the new one is on the drive and in
/// its place, and is put back when it cannot be. A crash between the two leaves `old`, which the library's next scan puts back.
pub(crate) fn replace_folder(fresh: &Path, folder: &Path, old: &Path) -> Result<(), String> {
    sync_tree(fresh);
    std::fs::rename(folder, old).map_err(|e| rename_error(folder, old, &e))?;
    if let Err(e) = std::fs::rename(fresh, folder) {
        let _ = std::fs::rename(old, folder);
        return Err(rename_error(fresh, folder, &e));
    }
    sync_path(folder.parent().unwrap_or(Path::new("")));
    let _ = std::fs::remove_dir_all(old);
    Ok(())
}

/// `fresh` in the place of the installed `target`, if there is one: `replace_folder`, with the old one aside as `.NAME.old`.
pub(crate) fn install_folder(fresh: &Path, target: &Path) -> Result<(), String> {
    let old = target.with_file_name(format!(".{}.old", target.file_name().unwrap_or_default().to_string_lossy()));
    if target.is_dir() {
        let _ = std::fs::remove_dir_all(&old);
        return replace_folder(fresh, target, &old);
    }
    sync_tree(fresh);
    std::fs::rename(fresh, target).map_err(|e| rename_error(fresh, target, &e))?;
    sync_path(target.parent().unwrap_or(Path::new("")));
    Ok(())
}

/// What an install that a crash or a power cut ended left set aside (`.NAME.old`), at the engine's start: a plugin build goes
/// back where none took its place, an asset library's version where the library has no other, and goes for good otherwise.
pub(crate) fn settle_installs() {
    let Ok(home) = data_home() else { return };
    let settle = |folder: &Path, one: bool| {
        let has_one = |folder: &Path| entries(folder).iter().any(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')));
        for old in entries(folder) {
            let leaf = old.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let Some(name) = leaf.strip_prefix('.').and_then(|n| n.strip_suffix(".old")).filter(|n| !n.is_empty()) else { continue };
            let target = folder.join(name);
            if exists(&target) || (one && has_one(folder)) {
                let _ = std::fs::remove_dir_all(&old);
            } else {
                let _ = std::fs::rename(&old, &target);
            }
        }
    };
    for format in ["clap", "lv2"] {
        entries(&home.join("Plugins").join(format)).iter().for_each(|version| settle(version, false));
    }
    entries(&home.join("AssetLibraries")).iter().for_each(|library| settle(library, true));
}

fn write_durably(file: &Path, text: &str) -> Result<(), String> {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary = file.parent().unwrap_or(Path::new("")).join(format!(".{name}.tmp"));
    std::fs::write(&temporary, text).map_err(|_| format!("cannot write {}", file.display()))?;
    sync_path(&temporary);
    std::fs::rename(&temporary, file).map_err(|e| rename_error(&temporary, file, &e))?;
    sync_path(file.parent().unwrap_or(Path::new("")));
    Ok(())
}

/// OSCAIRN_MOVE_CRASH_AT=N ends the process at the Nth journal step, OSCAIRN_MOVE_PAUSE_AT=N waits 4 s there (fault injection for tests).
pub(crate) fn crash_point() {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::OnceLock;
    static AT: OnceLock<(i64, i64)> = OnceLock::new();
    static COUNT: AtomicI64 = AtomicI64::new(0);
    let (at, pause) = *AT.get_or_init(|| {
        let read = |name: &str| std::env::var(name).ok().map_or(0, |v| atol(&v));
        (read("OSCAIRN_MOVE_CRASH_AT"), read("OSCAIRN_MOVE_PAUSE_AT"))
    });
    let count = COUNT.fetch_add(1, Ordering::SeqCst) + 1;
    if at > 0 && count == at {
        crate::sys::exit_now(86);
    }
    if pause > 0 && count == pause {
        std::thread::sleep(std::time::Duration::from_secs(4));
    }
}

/// C's atol: leading spaces, a sign, the digits.
fn atol(s: &str) -> i64 {
    let s = s.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let (negative, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, s.get(1..).unwrap_or("")),
        Some(b'+') => (false, s.get(1..).unwrap_or("")),
        _ => (false, s),
    };
    let n = digits.bytes().take_while(u8::is_ascii_digit).fold(0i64, |n, d| n.wrapping_mul(10).wrapping_add(i64::from(d - b'0')));
    if negative {
        n.wrapping_neg()
    } else {
        n
    }
}

/// A move's folder emptied of what a move makes (its journal and copies) and removed only when
/// nothing else is left in it: an item folder there is never removed by a settle.
pub fn remove_move_dir(dir: &Path) {
    for entry in entries(dir) {
        let name = entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name == "move.json" || name == ".move.json.tmp" || (name.len() > 4 && name.ends_with(".new")) {
            remove_all(&entry);
        }
    }
    let _ = std::fs::remove_dir(dir); // fails, leaving it, while anything else is there
}

pub(crate) fn remove_all(p: &Path) {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            let _ = std::fs::remove_dir_all(p);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(p);
        }
        Err(_) => {}
    }
}

pub(crate) fn exists(p: &Path) -> bool {
    std::fs::metadata(p).is_ok()
}

pub(crate) fn rename_durably(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| rename_error(from, to, &e))?;
    let (a, b) = (to.parent().unwrap_or(Path::new("")), from.parent().unwrap_or(Path::new("")));
    sync_path(a);
    if a != b {
        sync_path(b);
    }
    crash_point();
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct JournalItem {
    pub id: String,
    pub kind: String,
    pub revision: String,
    /// The item's folder, relative to the data folder.
    pub path: String,
}

/// A move's journal, Moves/<move>/move.json, written durably before the first rename.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Journal {
    pub move_id: String,
    pub date: String,
    pub state: String,
    pub plugin: PluginVersion,
    pub to: String,
    pub items: Vec<JournalItem>,
    pub undoing: Vec<String>,
}

pub(crate) fn journal_of(move_id: &str) -> Result<PathBuf, String> {
    Ok(moves_folder()?.join(move_id).join("move.json"))
}

/// Where an item a journal names is: its path is relative to the data folder.
pub(crate) fn place(relative: &str) -> Result<PathBuf, String> {
    Ok(data_home()?.join(relative))
}

pub fn read_journal(move_id: &str) -> Result<Journal, String> {
    let no = || format!("no move {move_id}");
    if move_id.is_empty() || move_id.contains(['/', '\\', ':', '\0']) || move_id.starts_with('.') {
        return Err(no());
    }
    let bytes = slurp(&journal_of(move_id)?).map_err(|_| no())?;
    let doc = parse(&bytes)?;
    let p = doc.member("plugin");
    let field = |name: &str| text(p.and_then(|p| p.member(name)));
    let mut j = Journal {
        move_id: move_id.into(),
        plugin: PluginVersion { format: field("format"), id: field("id"), version: field("version") },
        to: text(doc.member("to")),
        date: text(doc.member("date")),
        state: text(doc.member("state")),
        ..Journal::default()
    };
    let items = doc.member("items");
    if !matches!(j.state.as_str(), "preparing" | "swapping" | "done") || !matches!(items, Some(Value::Array(_))) {
        return Err(format!("move {move_id} has a journal that cannot be read"));
    }
    for i in elements(items) {
        j.items.push(JournalItem {
            id: text(i.member("id")),
            kind: text(i.member("kind")),
            revision: text(i.member("revision")),
            path: text(i.member("path")),
        });
    }
    j.undoing = elements(doc.member("undoing")).iter().map(|u| text(Some(u))).collect();
    for i in &j.items {
        let path = Path::new(&i.path);
        if i.id.is_empty()
            || i.id.contains(['/', '\\', ':', '\0'])
            || i.id.starts_with('.')
            || i.path.is_empty()
            || rooted(path)
            || elements_of(path).iter().any(|c| c == ".." || c == ".")
        {
            return Err(format!("move {move_id} names an item it cannot keep"));
        }
    }
    Ok(j)
}

pub fn write_journal(j: &Journal) -> Result<(), String> {
    let items: Vec<String> = j
        .items
        .iter()
        .map(|i| format!("{{\"id\":{},\"kind\":{},\"revision\":{},\"path\":{}}}", quote(&i.id), quote(&i.kind), quote(&i.revision), quote(&i.path)))
        .collect();
    let undoing: Vec<String> = j.undoing.iter().map(|u| quote(u)).collect();
    write_durably(
        &journal_of(&j.move_id)?,
        &format!(
            "{{\"plugin\":{{\"format\":{},\"id\":{},\"version\":{}}},\"to\":{},\"date\":{},\"state\":{},\"items\":[{}],\"undoing\":[{}]}}\n",
            quote(&j.plugin.format),
            quote(&j.plugin.id),
            quote(&j.plugin.version),
            quote(&j.to),
            quote(&j.date),
            quote(&j.state),
            items.join(","),
            undoing.join(",")
        ),
    )?;
    crash_point();
    Ok(())
}

/// A move being swapped, settled from what is on disk: an item whose old folder went aside and
/// whose copy is not in place yet takes its copy (forward), one whose copy is gone takes its old
/// folder back; one not started stays. The items swapped are recorded and the move is done; none:
/// the move goes. Each step is safe to run again.
pub fn settle_swap(j: &mut Journal) -> Result<BTreeSet<String>, String> {
    let dir = moves_folder()?.join(&j.move_id);
    let mut swapped = BTreeSet::new();
    let mut kept = Vec::new();
    for i in &j.items {
        let (at, aside, copy) = (place(&i.path)?, dir.join(&i.id), dir.join(format!("{}.new", i.id)));
        let (here, set, ready) = (exists(&at), exists(&aside), exists(&copy));
        if here && set {
            if ready {
                remove_all(&copy);
            }
        } else if here {
            if ready {
                remove_all(&copy);
            }
            continue; // not started: the item as it was
        } else if ready {
            rename_durably(&copy, &at)?; // forward: the copy takes its place
        } else if set {
            rename_durably(&aside, &at)?; // no copy: the old folder back
            continue;
        } else {
            continue; // neither: nothing here to keep
        }
        swapped.insert(i.id.clone());
        kept.push(i.clone());
    }
    j.items = kept;
    j.state = "done".into();
    if j.items.is_empty() {
        remove_move_dir(&dir);
    } else {
        write_journal(j)?;
    }
    Ok(swapped)
}

/// An undo being put back, settled the same way: an item whose moved folder went aside takes its
/// kept folder (forward) or, that gone, its moved folder back. Items put back leave the move; none
/// left: the move goes.
pub fn settle_undo(j: &mut Journal) -> Result<BTreeSet<String>, String> {
    let dir = moves_folder()?.join(&j.move_id);
    let mut undone = BTreeSet::new();
    for id in &j.undoing {
        let Some(i) = j.items.iter().find(|x| &x.id == id) else { continue };
        let (at, kept, moved) = (place(&i.path)?, dir.join(id), dir.join(format!(".{id}.undone")));
        let (here, set, gone) = (exists(&at), exists(&kept), exists(&moved));
        if here && !set {
            if gone {
                remove_all(&moved);
            }
            undone.insert(id.clone()); // put back
            continue;
        }
        if here {
            continue; // not started
        }
        if set {
            rename_durably(&kept, &at)?;
            if gone {
                remove_all(&moved);
            }
            undone.insert(id.clone());
            continue;
        }
        if gone {
            rename_durably(&moved, &at)?; // the moved folder back
        }
    }
    j.items.retain(|i| !undone.contains(&i.id));
    j.undoing.clear();
    if j.items.is_empty() {
        remove_move_dir(&dir);
    } else {
        write_journal(j)?;
    }
    Ok(undone)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The new item cannot take its place: the old one is back in it.
    #[test]
    fn an_item_not_replaced_is_put_back() {
        let home = std::env::temp_dir().join(format!("oscairn-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (folder, old) = (home.join("Song"), home.join(".Song.old"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("kept"), b"1").unwrap();
        assert!(replace_folder(&home.join("missing"), &folder, &old).is_err());
        assert!(folder.join("kept").is_file() && !old.exists());
        let fresh = home.join(".Song.new");
        std::fs::create_dir(&fresh).unwrap();
        replace_folder(&fresh, &folder, &old).unwrap();
        assert!(folder.is_dir() && !folder.join("kept").exists() && !old.exists() && !fresh.exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn rooted_is_more_than_absolute_on_windows() {
        assert!(rooted(Path::new("/abs")));
        assert!(!rooted(Path::new("Library/A")));
        for p in ["C:abs", r"C:\abs", r"\abs", r"\\server\share\abs"] {
            assert_eq!(rooted(Path::new(p)), cfg!(windows), "{p}");
        }
    }

    // On Windows the real path has the extended-length prefix, as oscairn-plugin-check's data folder has.
    #[test]
    fn a_folder_named_by_its_real_path_is_inside_the_data_folder() {
        let home = std::env::temp_dir().join(format!("oscairn-inside-{}", std::process::id()));
        std::fs::create_dir_all(home.join("Library").join("A")).unwrap();
        let real = std::fs::canonicalize(&home).unwrap();
        for data in [&home, &real] {
            crate::files::TEST_DATA_HOME.with_borrow_mut(|h| *h = Some(data.clone()));
            for folder in [&home, &real] {
                assert_eq!(inside_data(&folder.join("Library").join("A")), "Library/A", "{} in {}", folder.display(), data.display());
                assert_eq!(inside_data(&folder.join("Library").join("gone")), "Library/gone");
            }
        }
        assert_eq!(inside_data(&std::env::temp_dir()), "");
        crate::files::TEST_DATA_HOME.with_borrow_mut(|h| *h = None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn paths_as_std_filesystem_has_them() {
        let n = |p: &str| lexically_normal(Path::new(p)).to_string_lossy().into_owned();
        assert_eq!(n("/a/./b/../c"), "/a/c");
        assert_eq!(n("a/.."), ".");
        assert_eq!(n("/.."), "/");
        assert_eq!(n("../a"), "../a");
        assert_eq!(n("a/b/"), "a/b/");
        let r = |a: &str, b: &str| lexically_relative(Path::new(a), Path::new(b)).to_string_lossy().into_owned();
        assert_eq!(r("/home/Moves/x", "/home"), "Moves/x");
        assert_eq!(r("/home", "/home"), ".");
        assert_eq!(r("/other/x", "/home"), "../other/x");
        assert_eq!(r("a", "/home"), "");
        assert_eq!(atol(" 12x"), 12);
        assert_eq!(atol("-3"), -3);
    }
}

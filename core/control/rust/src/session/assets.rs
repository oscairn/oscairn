// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sound asset store and `assets.*` session methods (`core/plugin-host/src/assets.cpp` and
//! `core/control/src/performance.cpp` RFC 0009): `register_asset_folder`, `import_asset`,
//! `asset_libraries`, `uninstall_asset_library`, and `collect_assets`.

use super::performance::sha256_file;
use super::Session;
use crate::files::item_types::{self, built_in};
use crate::files::library::{self, InstalledLibrary, Library};
use crate::files::versions::stored_builds;
use crate::files::{data_home, write_atomically};
use crate::json::{self, quote, Value};
use crate::sys;
use oscairn_package::rules::platform;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
#[cfg(unix)]
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// `Control::AssetFolder`: the registered library holding a folder and its path inside it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetFolder {
    pub library: String,
    pub directory: String,
}

/// `assets::Ref` / `kick::clap::AssetReference`: a file inside an asset library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportedAsset {
    pub library: String,
    pub path: String,
    pub sha256: String,
}

/// `Control::AssetLibrary`: one entry from `assets.libraries`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetLibrary {
    pub id: String,
    pub name: String,
    pub path: String,
    pub files: usize,
}

/// `Control::AssetCollection`: what `assets.collect` found or removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetCollection {
    pub libraries: Vec<String>,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
struct StoredLibrary {
    id: String,
    name: String,
    path: String,
    fingerprint: String,
}

#[derive(Clone, Debug)]
struct IndexEntry {
    size: u64,
    modified: i64,
    sha256: String,
}

#[derive(Clone, Debug)]
struct AssetRef {
    library: String,
    sha256: String,
}

static RECORDED_MUTEX: Mutex<()> = Mutex::new(());

fn recorded_lock() -> MutexGuard<'static, ()> {
    RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn bad(why: impl std::fmt::Display) -> String {
    format!("Performance: {why}")
}

fn assets_root() -> Result<PathBuf, String> {
    Ok(data_home()?.join("assets"))
}

fn plain(s: &str) -> bool {
    !s.contains(['\t', '\n', '\r', '\0'])
}

fn plain_library_id(id: &str) -> bool {
    !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.contains('\0') && !id.starts_with('.')
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    #[cfg(unix)]
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).map_err(|_| "no source of randomness".to_owned())?;
    #[cfg(windows)]
    sys::random(&mut bytes).map_err(|_| "no source of randomness".to_owned())?;
    let mut out = String::with_capacity(16);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

fn registry_lock(root: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("cannot lock the sound asset registry in {}: {e}", root.display()))?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(root.join(".lock")).map_err(|_| format!("cannot lock the sound asset registry in {}", root.display()))?;
    file.lock().map_err(|_| "cannot lock the sound asset registry".to_owned())?;
    Ok(file)
}

fn load_libraries(root: &Path) -> BTreeMap<String, StoredLibrary> {
    let mut out = BTreeMap::new();
    let Ok(bytes) = std::fs::read(root.join("libraries.tsv")) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n') {
        let mut parts = line.splitn(4, '\t');
        let (Some(id), Some(fingerprint), Some(path), Some(name)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        // Matches C++ std::getline(fields, l.name): fails when the 4th field is empty at EOF.
        if name.is_empty() {
            continue;
        }
        out.insert(id.to_owned(), StoredLibrary { id: id.to_owned(), name: name.to_owned(), path: path.to_owned(), fingerprint: fingerprint.to_owned() });
    }
    out
}

fn save_libraries(root: &Path, libraries: &BTreeMap<String, StoredLibrary>) -> Result<(), String> {
    let mut text = String::new();
    for l in libraries.values() {
        text.push_str(&l.id);
        text.push('\t');
        text.push_str(&l.fingerprint);
        text.push('\t');
        text.push_str(&l.path);
        text.push('\t');
        text.push_str(&l.name);
        text.push('\n');
    }
    crate::files::write_atomically(&root.join("libraries.tsv"), &text)
}

fn load_index(root: &Path, id: &str) -> BTreeMap<String, IndexEntry> {
    let mut out = BTreeMap::new();
    if !plain_library_id(id) {
        return out;
    }
    let Ok(bytes) = std::fs::read(root.join("index").join(format!("{id}.tsv"))) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n') {
        let mut parts = line.splitn(4, '\t');
        let (Some(size_s), Some(mod_s), Some(sha256), Some(path)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        if path.is_empty() {
            continue;
        }
        let (Ok(size), Ok(modified)) = (size_s.trim().parse::<u64>(), mod_s.trim().parse::<i64>()) else { continue };
        out.insert(path.to_owned(), IndexEntry { size, modified, sha256: sha256.to_owned() });
    }
    out
}

fn save_index(root: &Path, id: &str, entries: &BTreeMap<String, IndexEntry>) -> Result<(), String> {
    let mut text = String::new();
    for (path, e) in entries {
        use std::fmt::Write;
        let _ = writeln!(text, "{}\t{}\t{}\t{path}", e.size, e.modified, e.sha256);
    }
    crate::files::write_atomically(&root.join("index").join(format!("{id}.tsv")), &text)
}

/// The library index `hash_of` used last (its file, that file's stamp and size, its entries), so that a plugin resolving
/// a library's files one by one does not read the index for each. Held while an index is read, changed and written:
/// threads resolve at once (a worker's supervisor, a DAW's other instances).
type LastIndex = Option<(PathBuf, Option<(i64, u64)>, BTreeMap<String, IndexEntry>)>;
static LAST_INDEX: Mutex<LastIndex> = Mutex::new(None);

fn hash_of(root: &Path, id: &str, base: &Path, relative: &str) -> Result<String, String> {
    let file = base.join(relative);
    let size = std::fs::metadata(&file).map_err(|_| format!("cannot read {}", file.display()))?.len();
    let time = library::stamp(&file).ok_or_else(|| format!("cannot read {}", file.display()))?;
    let index = root.join("index").join(format!("{id}.tsv"));
    let stamp = || Some((library::stamp(&index)?, std::fs::metadata(&index).ok()?.len()));
    let mut last = LAST_INDEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = stamp();
    let mut entries = match last.take() {
        Some((file, at, entries)) if file == index && at.is_some() && at == now => entries,
        _ => load_index(root, id),
    };
    let known = entries.get(relative).filter(|e| e.size == size && e.modified == time).map(|e| e.sha256.clone());
    let sha = match known {
        Some(sha) => sha,
        None => {
            let sha = sha256_file(&file)?;
            entries.insert(relative.to_owned(), IndexEntry { size, modified: time, sha256: sha.clone() });
            save_index(root, id, &entries)?;
            sha
        }
    };
    *last = Some((index.clone(), stamp(), entries));
    Ok(sha)
}

/// assets::Store::resolve (assets.cpp): a library's file by its path, or with a known hash identical bytes in any library.
/// Content references resolve through the installed sample packs and waveforms (assets.cpp:593-609).
fn resolve_here(library: &str, path: &str, sha256: &str) -> Result<String, String> {
    let root = assets_root()?;
    resolve_here_at(&root, library, path, sha256)
}

pub(super) fn resolve_here_at(root: &Path, library: &str, path: &str, sha256: &str) -> Result<String, String> {
    resolve_ref(root, library, path, sha256).map(|(file, _)| file)
}
/// The file and its hash (a content reference's is its id).
fn resolve_ref(root: &Path, library: &str, path: &str, sha256: &str) -> Result<(String, String), String> {
    if let Some((handler, id)) = path.split_once(':').filter(|(h, id)| matches!(*h, "sample" | "waveform") && id.len() == 64 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))) {
        if !sha256.is_empty() && sha256 != id {
            return Err(format!("{path}: its digest is not its id"));
        }
        return Ok((super::samples::resolve(root, handler, id)?, id.to_owned()));
    }
    super::export::check_relative_asset_path(path)?;
    let libraries = load_libraries(root);
    let found = libraries.get(library);
    if let Some(l) = found {
        let base = weakly_canonical(Path::new(&l.path)); // compared with a canonical file
        if let Some((base, file)) = base.and_then(|b| std::fs::canonicalize(b.join(path)).ok().map(|f| (b, f))) {
            if !file.starts_with(&base) {
                return Err(format!("{path} is outside library {}", l.name));
            }
            if !file.is_file() {
                return Err(format!("{path} is not a file"));
            }
            let hash = hash_of(root, library, &base, path)?;
            if sha256.is_empty() || sha256 == hash {
                // Plain on Windows, as the C++ gave it: a plugin joins names to it with "/", which an extended-length path does not take.
                return Ok((crate::files::written(&file).to_string_lossy().into_owned(), hash));
            }
        }
    }
    // Identical bytes anywhere satisfy a reference with a known hash (RFC 0009 decisions).
    if !sha256.is_empty() {
        for (id, l) in &libraries {
            for (relative, e) in load_index(root, id) {
                let file = Path::new(&l.path).join(&relative);
                if e.sha256 == sha256 && file.is_file() && hash_of(root, id, Path::new(&l.path), &relative).is_ok_and(|h| h == sha256) {
                    return Ok((file.to_string_lossy().into_owned(), sha256.to_owned()));
                }
            }
        }
    }
    let Some(l) = found else { return Err(format!("{path} not found: library {library} is not registered")) };
    if Path::new(&l.path).join(path).exists() {
        return Err(format!("{path} changed since it was saved (library {})", l.name));
    }
    Err(format!("{path} not found in library {} ({})", l.name, l.path.replace('\\', "/")))
}

fn ensure_user_library(root: &Path) -> Result<StoredLibrary, String> {
    let _lock = registry_lock(root)?;
    let mut libraries = load_libraries(root);
    if let Some(existing) = libraries.get("user") {
        return Ok(existing.clone());
    }
    let user_dir = root.join("user");
    std::fs::create_dir_all(&user_dir).map_err(|e| format!("cannot create {}: {e}", user_dir.display()))?;
    let entry = StoredLibrary {
        id: "user".to_owned(),
        name: "User library".to_owned(),
        path: user_dir.to_string_lossy().into_owned(),
        fingerprint: String::new(),
    };
    libraries.insert("user".to_owned(), entry.clone());
    save_libraries(root, &libraries)?;
    Ok(entry)
}

fn weakly_canonical(path: &Path) -> Option<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(path) {
        return Some(c);
    }
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().ok()?.join(path) };
    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    let mut base = None;
    loop {
        if let Ok(c) = std::fs::canonicalize(cur) {
            base = Some(c);
            break;
        }
        let Some(name) = cur.file_name() else { break };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else { break };
        cur = parent;
    }
    let mut out = base.unwrap_or_else(|| PathBuf::from(cur));
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    let mut normalized = PathBuf::new();
    for c in out.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            c => normalized.push(c),
        }
    }
    Some(normalized)
}

fn locate(root: &Path, directory: &Path) -> Option<AssetFolder> {
    let path = std::fs::canonicalize(directory).ok()?;
    for (id, l) in load_libraries(root) {
        let Some(base) = weakly_canonical(Path::new(&l.path)) else { continue };
        let Ok(rel) = path.strip_prefix(&base) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        return Some(AssetFolder { library: id, directory: if rel_str == "." { String::new() } else { rel_str } });
    }
    None
}

/// Store::registerFolder with the library's own ID, and its name: an installed asset library's tree, its files' hashes known.
pub(super) fn register_library(root: &Path, folder: &Path, id: &str, name: &str, files: &[(String, String)]) -> Result<(), String> {
    register(root, folder, Some((id, name)), files).map(drop)
}

/// Store::registerFolder: every regular file's hash now, so later loads only check sizes and times. Its ID: the one given,
/// else the one it has, else a new one. `known`: files' hashes that need no reading.
fn register(root: &Path, folder: &Path, given: Option<(&str, &str)>, known: &[(String, String)]) -> Result<String, String> {
    let _lock = registry_lock(root)?;
    let mut libraries = load_libraries(root);
    let path = std::fs::canonicalize(folder).map_err(|_| format!("folder not found: {}", folder.display()))?;
    if !path.is_dir() {
        return Err(format!("folder not found: {}", folder.display()));
    }
    let path_str = crate::files::written(&path).to_string_lossy().into_owned(); // as the C++ store writes it
    if !plain(&path_str) {
        return Err(format!("folder path contains tabs or line breaks: {path_str}"));
    }
    let id = match (given, libraries.iter().find(|(_, l)| l.path == path_str)) {
        (Some((id, _)), _) => id.to_owned(),
        (None, Some((existing, _))) => existing.clone(),
        (None, None) => random_id()?,
    };
    // Held while the index is read and written, as in hash_of, which reads it again after this.
    let mut last = LAST_INDEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *last = None;
    let known: BTreeMap<&str, &str> = known.iter().map(|(f, sha)| (f.as_str(), sha.as_str())).collect();
    let old_entries = load_index(root, &id);
    let mut files = Vec::new();
    walk_regular_files(&path, &path, &mut files)?;
    let mut fresh = BTreeMap::new();
    for file in files {
        let Ok(rel) = file.strip_prefix(&path) else { continue };
        let relative = rel.to_string_lossy().replace('\\', "/");
        if !plain(&relative) {
            continue;
        }
        let size = std::fs::metadata(&file).map_err(|_| format!("cannot read {}", file.display()))?.len();
        let time = library::stamp(&file).ok_or_else(|| format!("cannot read {}", file.display()))?;
        let entry = match (known.get(relative.as_str()), old_entries.get(&relative)) {
            (Some(sha), _) => IndexEntry { size, modified: time, sha256: (*sha).to_owned() },
            (None, Some(old)) if old.size == size && old.modified == time => old.clone(),
            _ => IndexEntry { size, modified: time, sha256: sha256_file(&file)? },
        };
        fresh.insert(relative, entry);
    }
    save_index(root, &id, &fresh)?;
    let mut hashes: Vec<&str> = fresh.values().map(|e| e.sha256.as_str()).collect();
    hashes.sort_unstable();
    let all: String = hashes.concat();
    let name = match given {
        Some((_, name)) if !name.is_empty() => name.to_owned(),
        _ => path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    libraries.insert(id.clone(), StoredLibrary { id: id.clone(), name, path: path_str, fingerprint: sha256_hex(all.as_bytes()) });
    save_libraries(root, &libraries)?;
    Ok(id)
}

fn walk_regular_files(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(()) };
    for entry in rd {
        let Ok(entry) = entry else { continue };
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            walk_regular_files(base, &path, out)?;
        } else if ft.is_file() {
            if out.len() >= 200_000 {
                return Err(format!("folder has more than 200,000 files: {}", base.display()));
            }
            out.push(path);
        }
    }
    Ok(())
}

fn asset_libraries_dir(root: &Path) -> PathBuf {
    root.parent().unwrap_or_else(|| Path::new("")).join("AssetLibraries")
}

fn library_version(root: &Path, id: &str) -> String {
    if !plain_library_id(id) {
        return String::new();
    }
    let Ok(rd) = std::fs::read_dir(asset_libraries_dir(root).join(id)) else { return String::new() };
    for entry in rd.map_while(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && entry.path().is_dir() {
            return name;
        }
    }
    String::new()
}

fn installed_libraries(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(asset_libraries_dir(root)) else { return out };
    for entry in rd.map_while(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && entry.path().is_dir() && !library_version(root, &name).is_empty() {
            out.push(name);
        }
    }
    out.sort();
    out
}

fn library_is_dependency(root: &Path, id: &str) -> bool {
    if !plain_library_id(id) {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(asset_libraries_dir(root).join(id).join(".terms")) else { return false };
    let Some(line) = text.lines().next() else { return false };
    let mut dependency = false;
    for field in line.split('\t').skip(1) {
        dependency = field == "1";
    }
    dependency
}

/// An installed asset library's name in the registry (empty: none).
pub(super) fn library_name(root: &Path, id: &str) -> String {
    load_libraries(root).remove(id).map(|l| l.name).unwrap_or_default()
}

pub(super) fn remove_library(root: &Path, id: &str) -> Result<(), String> {
    if !plain_library_id(id) || library_version(root, id).is_empty() {
        return Err(format!("no asset library {id} is installed"));
    }
    let _lock = registry_lock(root)?;
    let mut libraries = load_libraries(root);
    let base = asset_libraries_dir(root);
    let going = base.join(format!(".{id}.removing"));
    let _ = std::fs::remove_dir_all(&going);
    std::fs::rename(base.join(id), &going).map_err(|e| format!("cannot remove asset library {id}: {e}"))?;
    libraries.remove(id);
    let _ = std::fs::remove_file(root.join("index").join(format!("{id}.tsv")));
    save_libraries(root, &libraries)?;
    let _ = std::fs::remove_dir_all(&going);
    Ok(())
}

fn sweep(root: &Path, remove: bool) -> Result<(usize, u64), String> {
    let _lock = registry_lock(root)?;
    let mut count = 0usize;
    let mut bytes = 0u64;
    let Ok(rd) = std::fs::read_dir(root.join("store")) else { return Ok((0, 0)) };
    for entry in rd.map_while(Result::ok) {
        let path = entry.path();
        let Ok((is_plain, nlink, size)) = sys::hard_link_count(&path) else { continue };
        let partial = entry.file_name().to_string_lossy().starts_with('.');
        if !partial && (!is_plain || nlink > 1) {
            continue;
        }
        count += 1;
        bytes = bytes.saturating_add(size);
        if remove {
            let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
        }
    }
    Ok((count, bytes))
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%' && i + 2 < b.len() {
            let n = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).map_or(0, |h| {
                let digits: String = h.chars().take_while(char::is_ascii_hexdigit).collect();
                u8::from_str_radix(&digits, 16).unwrap_or(0)
            });
            out.push(n);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_roots(root: &Path) -> BTreeMap<PathBuf, Vec<AssetRef>> {
    let mut out: BTreeMap<PathBuf, Vec<AssetRef>> = BTreeMap::new();
    let Ok(bytes) = std::fs::read(root.join("roots.tsv")) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n') {
        let mut fields = line.splitn(4, '\t');
        let Some(folder) = fields.next() else { continue };
        if folder.is_empty() {
            continue;
        }
        let refs = out.entry(PathBuf::from(unescape(folder))).or_default();
        if let (Some(library), Some(sha256), Some(path)) = (fields.next(), fields.next(), fields.next()) {
            if !path.is_empty() {
                refs.push(AssetRef { library: library.to_owned(), sha256: sha256.to_owned() });
            }
        }
    }
    out
}

fn count_tree_files(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else { continue };
        for entry in rd.map_while(Result::ok) {
            let path = entry.path();
            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.is_file() {
                    files += 1;
                    bytes = bytes.saturating_add(meta.len());
                } else if meta.is_dir() && !entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
                    stack.push(path);
                }
            }
        }
    }
    (files, bytes)
}

fn json_text(v: Option<&Value>) -> Result<String, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err("expected string".into()),
    }
}

fn json_array(v: Option<&Value>, limit: usize) -> Result<&[Value], String> {
    match v {
        Some(Value::Array(a)) if a.len() <= limit => Ok(a),
        _ => Err("expected array".into()),
    }
}

fn assets_of(manifest: &Path) -> Result<Vec<AssetRef>, String> {
    let bytes = crate::files::info::read_bounded(manifest, 4 * 1024 * 1024)?;
    let doc = json::parse(&bytes).ok_or_else(|| bad(format!("invalid JSON in {}", manifest.display())))?;
    let mut out = Vec::new();
    let nodes = match doc.member("nodes") {
        Some(n) => json_array(Some(n), 256)?,
        None => &[],
    };
    for node in nodes {
        if let Some(a_val) = node.member("assets") {
            for a in json_array(Some(a_val), 65536)? {
                let _ = json_text(a.member("path"))?;
                out.push(AssetRef { library: json_text(a.member("library"))?, sha256: json_text(a.member("sha256"))? });
            }
        }
    }
    Ok(out)
}

struct StoredIdentity {
    id: String,
    version: String,
    name: String,
}

fn stored_identity(folder: &Path) -> StoredIdentity {
    let empty = StoredIdentity { id: String::new(), version: String::new(), name: String::new() };
    let Ok(bytes) = crate::files::info::read_bounded(&folder.join("plugin.json"), 64 * 1024) else { return empty };
    let Some(doc) = json::parse(&bytes) else { return empty };
    let (Ok(_format), Ok(id), Ok(version), Ok(name), Ok(_license)) =
        (json_text(doc.member("format")), json_text(doc.member("id")), json_text(doc.member("version")), json_text(doc.member("name")), json_text(doc.member("license")))
    else {
        return empty;
    };
    StoredIdentity { id, version, name }
}

// Recorded package entries (`packages.json`), matching `performance.cpp`'s `readRecorded`/`writeRecorded`/`present`.
struct RecordedPart {
    kind: String,
    role: String,
    id: String,
    version: String,
    name: String,
    platform: String,
    items: i64,
    installed: u64,
    listing: String,
    permissions: Vec<String>,
    builds: Vec<(String, String, String)>,
}

struct Recorded {
    id: String,
    version: String,
    kind: String,
    repository: String,
    plugins: Vec<(String, String, String)>,
    sha256: String,
    signers: Vec<String>,
    other_build: bool,
    needs: Vec<(String, String)>,
    name: String,
    parts: Vec<RecordedPart>,
    optional: Vec<String>,
}

fn read_recorded(data: &Path) -> Vec<Recorded> {
    let file = data.join("packages.json");
    if !file.exists() {
        return Vec::new();
    }
    let parse = || -> Result<Vec<Recorded>, String> {
        let bytes = crate::files::info::read_bounded(&file, 16 * 1024 * 1024)?;
        let doc = json::parse(&bytes).ok_or_else(|| "invalid JSON".to_owned())?;
        let mut out = Vec::new();
        for r in json_array(doc.member("packages"), 100_000)? {
            let mut x = Recorded {
                id: json_text(r.member("id"))?,
                version: json_text(r.member("version"))?,
                kind: json_text(r.member("kind"))?,
                repository: json_text(r.member("repository"))?,
                plugins: Vec::new(),
                sha256: if let Some(v) = r.member("sha256") { json_text(Some(v))? } else { String::new() },
                signers: Vec::new(),
                other_build: matches!(r.member("otherBuild"), Some(Value::Bool(true))),
                needs: Vec::new(),
                name: if let Some(v) = r.member("name") { json_text(Some(v))? } else { String::new() },
                parts: Vec::new(),
                optional: Vec::new(),
            };
            for p in json_array(r.member("plugins"), 4096)? {
                x.plugins.push((json_text(p.member("format"))?, json_text(p.member("id"))?, json_text(p.member("version"))?));
            }
            if let Some(v) = r.member("signers") {
                for k in json_array(Some(v), 64)? {
                    x.signers.push(json_text(Some(k))?);
                }
            }
            if let Some(v) = r.member("needs") {
                for n in json_array(Some(v), 512)? {
                    x.needs.push((json_text(n.member("id"))?, json_text(n.member("version"))?));
                }
            }
            if let Some(v) = r.member("parts") {
                for q in json_array(Some(v), 4096)? {
                    let items = match q.member("items") {
                        Some(Value::Number(n)) => n.parse::<i64>().unwrap_or(0),
                        _ => 0,
                    };
                    let installed = match q.member("installed") {
                        Some(Value::Number(n)) => n.parse::<u64>().unwrap_or_else(|_| n.parse::<f64>().map_or(0, |f| f.max(0.0) as u64)),
                        _ => 0,
                    };
                    let mut permissions = Vec::new();
                    if let Some(pv) = q.member("permissions") {
                        for g in json_array(Some(pv), 64)? {
                            permissions.push(json_text(Some(g))?);
                        }
                    }
                    let mut builds = Vec::new();
                    if let Some(bv) = q.member("builds") {
                        for b in json_array(Some(bv), 64)? {
                            builds.push((json_text(b.member("format"))?, json_text(b.member("id"))?, json_text(b.member("version"))?));
                        }
                    }
                    x.parts.push(RecordedPart {
                        kind: json_text(q.member("kind"))?,
                        role: json_text(q.member("role"))?,
                        id: json_text(q.member("id"))?,
                        version: json_text(q.member("version"))?,
                        name: json_text(q.member("name"))?,
                        platform: json_text(q.member("platform"))?,
                        items,
                        installed,
                        listing: json_text(q.member("listing"))?,
                        permissions,
                        builds,
                    });
                }
            }
            if let Some(v) = r.member("optional") {
                for o in json_array(Some(v), 4096)? {
                    x.optional.push(json_text(Some(o))?);
                }
            }
            out.push(x);
        }
        Ok(out)
    };
    parse().unwrap_or_default()
}

fn write_recorded(data: &Path, all: &[Recorded]) -> Result<(), String> {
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
        let signers: Vec<String> = r.signers.iter().map(|k| quote(k)).collect();
        let needs: Vec<String> = r.needs.iter().map(|(i, v)| format!(r#"{{"id":{},"version":{}}}"#, quote(i), quote(v))).collect();
        out += &format!(
            r#"{{"id":{},"version":{},"kind":{},"repository":{},"plugins":[{}],"sha256":{},"signers":[{}],"otherBuild":{},"needs":[{}],"name":{}"#,
            quote(&r.id),
            quote(&r.version),
            quote(&r.kind),
            quote(&r.repository),
            plugins.join(","),
            quote(&r.sha256),
            signers.join(","),
            if r.other_build { "true" } else { "false" },
            needs.join(","),
            quote(&r.name),
        );
        if r.kind == "package" {
            let mut parts = Vec::new();
            for q in &r.parts {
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
                    quote(&q.listing),
                );
                if q.kind == "app" {
                    let g: Vec<String> = q.permissions.iter().map(|x| quote(x)).collect();
                    part += &format!(r#","permissions":[{}]"#, g.join(","));
                }
                if q.kind == "build" {
                    let bs: Vec<String> =
                        q.builds.iter().map(|(f, i, v)| format!(r#"{{"format":{},"id":{},"version":{}}}"#, quote(f), quote(i), quote(v))).collect();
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
    write_atomically(&data.join("packages.json"), &format!("{{\"format\":\"oscairn.packages\",\"version\":2,\"packages\":[{out}]}}\n"))
}

fn has_stored_plugin(format: &str, id: &str, version: &str) -> bool {
    stored_builds(format, id, version).ok().is_some_and(|b| b.contains_key(&platform()))
}

fn present(r: &Recorded, data: &Path, root: &Path, libraries: &[InstalledLibrary]) -> bool {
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
        if r.plugins.iter().any(|(f, i, v)| has_stored_plugin(f, i, v)) {
            return true;
        }
        return !content && r.parts.iter().any(|q| q.kind == "assets" && !library_version(root, &q.id).is_empty());
    }
    if r.kind == "library" {
        return libraries.iter().any(|l| l.id == r.id);
    }
    if r.kind == "asset" {
        return library_version(root, &r.id) == r.version;
    }
    r.plugins.iter().any(|(f, i, v)| has_stored_plugin(f, i, v))
}

fn forget_removed(data: &Path, root: &Path, installed: &[InstalledLibrary]) -> Result<(), String> {
    let _lock = recorded_lock();
    let mut all = read_recorded(data);
    let before = all.len();
    all.retain(|r| present(r, data, root, installed));
    if all.len() != before {
        write_recorded(data, &all)?;
    }
    Ok(())
}

fn package_dependents(data: &Path, root: &Path, id: &str, installed: &[InstalledLibrary]) -> Vec<String> {
    let mut out = Vec::new();
    let _lock = recorded_lock();
    for r in read_recorded(data) {
        if r.id != id
            && present(&r, data, root, installed)
            && (r.needs.iter().any(|(nid, _)| nid == id) || r.parts.iter().any(|q| q.kind == "assets" && q.id == id))
        {
            out.push(if r.version.is_empty() { r.id } else { format!("{} {}", r.id, r.version) });
        }
    }
    out
}

/// A file just moved to `target`, in a folder perhaps just made: both names on the drive.
fn sync_names(target: &Path) {
    for folder in target.ancestors().skip(1).take(2) {
        crate::files::versions::sync_path(folder);
    }
}

/// `Store::import`.
fn import(root: &Path, file: &str) -> Result<ImportedAsset, String> {
    let src = Path::new(file);
    let Ok(meta) = std::fs::metadata(src) else {
        return Err(format!("file not found: {file}"));
    };
    if !meta.is_file() {
        return Err(format!("file not found: {file}"));
    }
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !plain(&name) || name.len() > 255 {
        return Err(format!("unsupported file name: {name}"));
    }
    let user = ensure_user_library(root)?;
    let size = meta.len();
    let room = sys::disk_space(Path::new(&user.path)).map_err(|_| format!("not enough room for {name}"))?.0;
    if size > room || room - size < (256u64 << 20) {
        return Err(format!("not enough room for {name}"));
    }
    let hash = sha256_file(src)?;
    let prefix = hash.get(..16).unwrap_or(&hash);
    let relative = format!("{prefix}/{name}");
    let target = Path::new(&user.path).join(&relative);
    if !target.exists() {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        // Whole or not there: a copy cut short under its own name would fail the check below at every later import. In its
        // own folder, as the user library may be on another drive.
        let partial = target.with_file_name(".partial");
        let copied = std::fs::File::create(&partial).and_then(|mut out| {
            std::io::copy(&mut std::fs::File::open(src)?, &mut out)?;
            out.sync_all()
        });
        if let Err(e) = copied.and_then(|()| std::fs::rename(&partial, &target)) {
            let _ = std::fs::remove_file(&partial);
            return Err(format!("cannot copy {file}: {e}"));
        }
        sync_names(&target);
    }
    if hash_of(root, "user", Path::new(&user.path), &relative)? != hash {
        return Err(format!("imported copy does not match: {name}"));
    }
    Ok(ImportedAsset { library: "user".to_owned(), path: relative, sha256: hash })
}

/// `Store::maxCreatedBytes`: a plugin's file is hashed and copied on the control thread, so its size bounds how long that takes.
const MAX_CREATED: u64 = 512 << 20;

/// The store as plugins ask for it (oscairn.assets, src/asset_store.rs): `assets::Store`'s calls on the data folder.
pub(crate) mod store {
    use super::*;
    use std::io::Read;

    pub fn resolve(library: &str, path: &str, sha256: &str) -> Result<(String, String), String> {
        resolve_ref(&assets_root()?, library, path, sha256)
    }
    pub fn resolve_sample(id: &str) -> Result<super::super::samples::Location, String> {
        super::super::samples::locate(&assets_root()?, id)?.ok_or_else(|| format!("sample {id} is not installed"))
    }
    /// `Store::libraryRoot`: an installed library's folder; none when it is not here or older than asked.
    pub fn library_root(id: &str, min_version: &str) -> Option<String> {
        let root = assets_root().ok()?;
        let version = library_version(&root, id);
        if version.is_empty() || (!min_version.is_empty() && crate::files::repository::older(&version, min_version)) {
            return None;
        }
        Some(asset_libraries_dir(&root).join(id).join(version).to_string_lossy().into_owned())
    }
    /// `Store::create`: a file a plugin in this process made, by its place in a library or copied into the user's.
    pub fn create(file: &str) -> Result<ImportedAsset, String> {
        create_at(&assets_root()?, file)
    }
    pub(super) fn create_at(root: &Path, file: &str) -> Result<ImportedAsset, String> {
        let path = Path::new(file);
        let size = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).ok_or_else(|| format!("file not found: {file}"))?.len();
        if let (Some(at), Some(name)) = (path.parent().and_then(|p| locate(root, p)), path.file_name()) {
            let name = name.to_string_lossy();
            let relative = if at.directory.is_empty() { name.into_owned() } else { format!("{}/{name}", at.directory) };
            // Its hash, and that it is inside the library (a link may lead out).
            if let Ok((_, sha256)) = resolve_ref(root, &at.library, &relative, "") {
                return Ok(ImportedAsset { library: at.library, path: relative, sha256 });
            }
        }
        if size > MAX_CREATED {
            return Err(format!("file too large for the user library (over 512 MiB): {file}"));
        }
        import(root, file)
    }
    /// `Store::createOpened`: a worker's file by its descriptor, just opened (read from where it is), hashed as it is copied,
    /// never past the size it had: a file that changes while it is read is refused.
    pub fn create_opened(file: &std::fs::File, name: &str) -> Result<ImportedAsset, String> {
        create_opened_at(&assets_root()?, file, name)
    }
    pub(super) fn create_opened_at(root: &Path, mut file: &std::fs::File, name: &str) -> Result<ImportedAsset, String> {
        if name.is_empty() || !plain(name) || name.len() > 255 || name.contains(['/', '\\', ':', '\0']) {
            return Err(format!("unsupported file name: {name}"));
        }
        let length = || file.metadata().ok().filter(std::fs::Metadata::is_file).map(|m| m.len());
        let size = length().ok_or_else(|| format!("not a regular file: {name}"))?;
        if size > MAX_CREATED {
            return Err(format!("file too large for the user library (over 512 MiB): {name}"));
        }
        let user = ensure_user_library(root)?;
        let room = sys::disk_space(Path::new(&user.path)).map_err(|_| format!("not enough room for {name}"))?.0;
        if room.checked_sub(size).is_none_or(|left| left < (256 << 20)) {
            return Err(format!("not enough room for {name}"));
        }
        let partial = root.join("store").join(format!(".{}.partial", random_id()?)); // swept if left
        std::fs::create_dir_all(root.join("store")).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
        let copied = (|| {
            use std::io::Write;
            let cannot = |e| format!("cannot write {}: {e}", partial.display());
            let changed = || format!("the file changed while it was read: {name}");
            let mut out = std::fs::File::create(&partial).map_err(cannot)?;
            let (mut hash, mut buffer, mut at) = (Sha256::new(), vec![0u8; 1 << 20], 0);
            while at < size {
                let want = (size - at).min(buffer.len() as u64) as usize;
                let chunk = buffer.get_mut(..want).unwrap_or_default();
                file.read_exact(chunk).map_err(|_| changed())?;
                if length() != Some(size) {
                    return Err(changed());
                }
                hash.update(&*chunk);
                out.write_all(chunk).map_err(cannot)?;
                at += want as u64;
            }
            if file.read(&mut [0]).ok() != Some(0) {
                return Err(changed());
            }
            let sha: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            let relative = format!("{}/{name}", sha.get(..16).unwrap_or(&sha));
            let target = Path::new(&user.path).join(&relative);
            if !target.exists() {
                crate::files::versions::sync_path(&partial); // before it has the name that says it is whole
                target.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::rename(&partial, &target)).map_err(cannot)?;
                sync_names(&target);
            }
            if hash_of(root, "user", Path::new(&user.path), &relative)? != sha {
                return Err(format!("imported copy does not match: {name}"));
            }
            Ok(ImportedAsset { library: "user".to_owned(), path: relative, sha256: sha })
        })();
        let _ = std::fs::remove_file(&partial);
        copied
    }
}

impl Session {
    /// Session's graph_.setAssets(&assets_): where its plugins resolve sound assets, in this process and in workers (the
    /// host's store, a C++ assets::Store while sample packs have no Rust reader; it outlives the Session); none: they cannot.
    /// The list of library items (oscairn.assets draft 5) is the session's own, with or without a store.
    pub fn set_assets(&mut self, assets: Option<oscairn_clap_host::oscairn_clap_assets>) {
        let null = std::ptr::null_mut();
        let none = oscairn_clap_host::oscairn_clap_assets { context: null, resolve: None, library_root: None, create: None, resolve_sample: None, items_context: null, items: None };
        let mut table = assets.unwrap_or(none); // no store: each of its calls fails as with none
        table.items_context = std::ptr::from_ref(self.item_listing).cast_mut().cast();
        table.items = Some(crate::asset_store::list_items);
        self.graph.set_assets(Some(table));
    }
    /// The data folder's store in Rust (src/asset_store.rs) for the session's plugins, in this process and in workers, where
    /// no host lends a C++ one: a process that is Rust alone, as the DAW plugin.
    pub fn use_own_assets(&mut self) {
        oscairn_engine_core::set_answer(crate::asset_store::answer);
        self.set_assets(Some(crate::asset_store::TABLE.0));
    }
    /// assets_.resolve: where a sound asset of a document is, or why it is not there; through the store the host lent
    /// (set_assets), or with none (a Rust-only process) or its own the data folder's store read here.
    pub(super) fn resolve_asset(&self, library: &str, path: &str, sha256: &str) -> Result<String, String> {
        if self.graph.assets().is_some_and(|a| a.context == crate::asset_store::TABLE.0.context) {
            return resolve_here(library, path, sha256);
        }
        match self.graph.assets() {
            Some(assets) if assets.resolve.is_some() => oscairn_clap_host::resolve_store_asset(&assets, library, path, sha256),
            _ => resolve_here(library, path, sha256),
        }
    }
    fn asset_library_users(&self, data: &Path, root: &Path, id: &str, lib: &mut Library) -> Vec<String> {
        let hashes: HashSet<String> = load_index(root, id).into_values().map(|e| e.sha256).collect();
        let uses = |refs: &[AssetRef]| refs.iter().any(|r| r.library == id || hashes.contains(&r.sha256));
        let mut out = Vec::new();
        let types = built_in();
        lib.rescan();
        for item in lib.items() {
            if item.in_place {
                continue;
            }
            let doc = item_types::item_type(&types, &item.kind).map_or("", |t| t.document.as_str());
            let label = if item.name.is_empty() { "Untitled" } else { &item.name };
            match assets_of(&Path::new(&item.path).join(doc)) {
                Ok(refs) => {
                    if uses(&refs) {
                        out.push(label.to_owned());
                    }
                }
                Err(_) => out.push(format!("{label} (unreadable, so it may use it)")),
            }
        }
        for &node_id in self.nodes.keys() {
            let Some(host) = self.graph.node(node_id).map(|n| n.host.clone()) else { continue };
            if let Ok(deps) = host.asset_dependencies() {
                if deps.iter().any(|(l, _, sha, _)| l == id || hashes.contains(sha)) {
                    out.push("the open Performance".to_owned());
                    break;
                }
            }
        }
        for (folder, saved) in read_roots(root) {
            let doc = folder.join("performance.json");
            if doc.exists() {
                let used = match assets_of(&doc) {
                    Ok(refs) => uses(&refs),
                    Err(_) => uses(&saved),
                };
                if used {
                    out.push(folder.to_string_lossy().into_owned());
                }
            } else if folder.parent().is_some_and(|p| !p.exists()) && uses(&saved) {
                out.push(format!("{} (not reachable now)", folder.display()));
            }
        }
        let installed = lib.installed();
        out.extend(package_dependents(data, root, id, &installed));
        for format in ["clap", "lv2"] {
            let Ok(rd) = std::fs::read_dir(data.join("Plugins").join(format)) else { continue };
            for entry in rd.map_while(Result::ok) {
                let Ok(text) = std::fs::read_to_string(entry.path().join("assets.tsv")) else { continue };
                if text.lines().any(|line| line.split('\t').next() == Some(id)) {
                    let p = stored_identity(&entry.path());
                    let label = if p.name.is_empty() { p.id } else { p.name };
                    out.push(format!("{label} {}", p.version));
                }
            }
        }
        out
    }

    /// `Session::registerAssetFolder`: returns the registered library containing `folder` (and its
    /// relative subdirectory), or registers and indexes `folder` in place.
    pub fn register_asset_folder(&self, folder: &str) -> Result<AssetFolder, String> {
        let root = assets_root()?;
        if let Some(found) = locate(&root, Path::new(folder)) {
            return Ok(found);
        }
        Ok(AssetFolder { library: register(&root, Path::new(folder), None, &[])?, directory: String::new() })
    }

    /// `Session::importAsset`: copies a regular file into the user asset library and indexes it.
    pub fn import_asset(&self, file: &str) -> Result<ImportedAsset, String> {
        import(&assets_root()?, file)
    }

    /// `Session::assetLibraries`: lists all registered asset libraries and their indexed file counts.
    pub fn asset_libraries(&self) -> Result<Vec<AssetLibrary>, String> {
        let root = assets_root()?;
        let mut out = Vec::new();
        for (id, l) in load_libraries(&root) {
            let files = load_index(&root, &id).len();
            out.push(AssetLibrary { id: l.id, name: l.name, path: l.path, files });
        }
        Ok(out)
    }

    /// `Session::uninstallAssetLibrary`: removes an installed asset package library when unused.
    pub fn uninstall_asset_library(&self, id: &str) -> Result<(), String> {
        self.uninstall_asset_library_with_force(id, false)
    }

    pub(super) fn uninstall_asset_library_with_force(&self, id: &str, even_if_used: bool) -> Result<(), String> {
        let data = data_home()?;
        let root = data.join("assets");
        if library_version(&root, id).is_empty() {
            return Err(bad(format!("no asset library {id} is installed from a package")));
        }
        let mut lib = Library::new(Path::new(""), built_in(), "")?;
        if !even_if_used {
            let users = self.asset_library_users(&data, &root, id, &mut lib);
            if !users.is_empty() {
                return Err(bad(format!("the asset library {id} is used by {}", users.join(", "))));
            }
        }
        remove_library(&root, id)?;
        let _ = sweep(&root, true)?;
        forget_removed(&data, &root, &lib.installed())?;
        Ok(())
    }

    /// `Session::collectAssets`: finds (and when `remove`, deletes) unused dependency asset
    /// libraries and unlinked or partial files in `assets/store`.
    pub fn collect_assets(&self, remove: bool) -> Result<AssetCollection, String> {
        let data = data_home()?;
        let root = data.join("assets");
        let mut out = AssetCollection::default();
        let mut lib: Option<Library> = None;
        for id in installed_libraries(&root) {
            if !library_is_dependency(&root, &id) {
                continue;
            }
            let opened = match lib.as_mut() {
                Some(l) => l,
                None => lib.insert(Library::new(Path::new(""), built_in(), "")?),
            };
            if !self.asset_library_users(&data, &root, &id, opened).is_empty() {
                continue;
            }
            out.libraries.push(id.clone());
            if remove {
                remove_library(&root, &id)?;
            } else {
                let version = library_version(&root, &id);
                if !version.is_empty() {
                    let (f, b) = count_tree_files(&asset_libraries_dir(&root).join(&id).join(version));
                    out.files += f;
                    out.bytes = out.bytes.saturating_add(b);
                }
            }
        }
        let (files, bytes) = sweep(&root, remove)?;
        out.files += files;
        out.bytes = out.bytes.saturating_add(bytes);
        if remove {
            let opened = match lib.as_mut() {
                Some(l) => l,
                None => lib.insert(Library::new(Path::new(""), built_in(), "")?),
            };
            forget_removed(&data, &root, &opened.installed())?;
        }
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A plugin's file becomes the user library's by its bytes, once; a library's own file is named where it is; a file
    /// too large is refused before it is read.
    #[test]
    fn a_plugins_file_becomes_an_asset() {
        let home = std::env::temp_dir().join(format!("oscairn-assets-test-{}", std::process::id()));
        let (root, library) = (home.join("assets"), home.join("tones"));
        std::fs::create_dir_all(library.join("a")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(library.join("a/tone.txt"), "tone").unwrap();
        std::fs::write(root.join("libraries.tsv"), format!("tones\t\t{}\tTones\n", library.display())).unwrap();
        let made = home.join("made.wav");
        std::fs::write(&made, "made").unwrap();
        let sha = sha256_hex(b"made");

        let opened = std::fs::File::open(&made).unwrap();
        let first = store::create_opened_at(&root, &opened, "made.wav").unwrap();
        assert_eq!(first, ImportedAsset { library: "user".into(), path: format!("{}/made.wav", &sha[..16]), sha256: sha.clone() });
        assert_eq!(store::create_at(&root, &made.to_string_lossy()).unwrap(), first, "by its path the same");
        let (file, hash) = resolve_ref(&root, "user", &first.path, "").unwrap();
        assert_eq!((std::fs::read(file).unwrap(), hash), (b"made".to_vec(), sha));
        assert_eq!(std::fs::read_dir(root.join("store")).unwrap().count(), 0, "no partial copy left");
        // A power cut leaves no short file under the name that says it is whole, nor loses the name (#862).
        let synced = |at: &Path| crate::files::versions::flushed(&root).iter().any(|p| p.canonicalize().ok() == Some(at.canonicalize().unwrap()));
        assert!(!crate::files::versions::flushed(&root.join("store")).is_empty(), "the copy is flushed before it is renamed");
        let imported = import(&root, &library.join("a/tone.txt").to_string_lossy()).unwrap();
        for asset in [&first, &imported] {
            let (file, _) = resolve_ref(&root, "user", &asset.path, "").unwrap();
            let folder = Path::new(&file).parent().unwrap();
            assert!(synced(folder) && synced(folder.parent().unwrap()), "{file}");
        }
        assert!(store::create_opened_at(&root, &opened, "../made.wav").is_err());
        for windows in ["..\\made.wav", "C:made.wav", "made\0.wav"] {
            assert!(store::create_opened_at(&root, &std::fs::File::open(&made).unwrap(), windows).is_err(), "{windows}");
        }
        // Windows does not open a folder as a file at all.
        assert!(std::fs::File::open(&home).map_or(cfg!(windows), |folder| store::create_opened_at(&root, &folder, "folder").is_err()));

        let inside = store::create_at(&root, &library.join("a/tone.txt").to_string_lossy()).unwrap();
        assert_eq!((inside.library.as_str(), inside.path.as_str()), ("tones", "a/tone.txt"));
        // The index last used is not trusted once the file it names changed.
        std::fs::write(library.join("a/tone.txt"), "another").unwrap();
        assert_eq!(resolve_ref(&root, "tones", "a/tone.txt", "").unwrap().1, sha256_hex(b"another"));

        let large = home.join("large.wav");
        std::fs::File::create(&large).unwrap().set_len(MAX_CREATED + 1).unwrap();
        assert!(store::create_at(&root, &large.to_string_lossy()).unwrap_err().contains("over 512 MiB"));
        assert!(store::create_opened_at(&root, &std::fs::File::open(&large).unwrap(), "large.wav").unwrap_err().contains("over 512 MiB"));
        std::fs::remove_dir_all(&home).unwrap();
    }

    fn write(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    fn failure(root: &Path, library: &str, path: &str, sha: &str) -> String {
        resolve_ref(root, library, path, sha).unwrap_err()
    }
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oscairn-assets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    // FIPS 180-4 / NIST example vectors.
    #[test]
    fn sha256_gives_the_nist_example_digests() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        assert_eq!(sha256_hex(&vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    // A registered folder keeps its ID, resolves its files and the content hash, and refuses what leaves it or changed.
    #[test]
    fn a_registered_folder_resolves_by_path_and_by_content_and_refuses_what_leaves_it_or_changed() {
        let dir = temp("registered");
        let (piano, other, root) = (dir.join("Grand piano \u{fc}"), dir.join("Other copy"), dir.join("store"));
        write(&piano.join("piano.sfz"), "<region> sample=samples/C4.wav\n");
        write(&piano.join("samples/C4.wav"), "C4 audio");
        write(&dir.join("outside.wav"), "outside");
        #[cfg(unix)] // making a link on Windows takes a privilege
        std::os::unix::fs::symlink(dir.join("outside.wav"), piano.join("samples/escape.wav")).unwrap();
        let id = register(&root, &piano, None, &[]).unwrap();
        assert_eq!(register(&root, &piano, None, &[]).unwrap(), id, "re-registering a folder keeps its ID");
        let libraries = load_libraries(&root);
        assert_eq!((libraries.len(), libraries[&id].name.as_str(), libraries[&id].fingerprint.len()), (1, "Grand piano \u{fc}", 64));
        assert_eq!(load_index(&root, &id).len(), 2, "indexed without its links");
        assert_eq!(locate(&root, &piano.join("samples")), Some(AssetFolder { library: id.clone(), directory: "samples".into() }), "locate a directory inside a library");
        assert_eq!(locate(&root, &dir), None, "directories outside libraries are not located");

        let (file, hash) = resolve_ref(&root, &id, "samples/C4.wav", "").unwrap();
        assert_eq!((Path::new(&file), hash.as_str()), (crate::files::written(&std::fs::canonicalize(piano.join("samples/C4.wav")).unwrap()).as_path(), sha256_hex(b"C4 audio").as_str()), "resolve fills in the content hash");
        #[cfg(unix)] // Windows allows no colon in a file name
        {
            write(&piano.join("samples/folder.name/file:part"), "colon");
            register(&root, &piano, None, &[]).unwrap();
            let colon = resolve_ref(&root, "", "samples/folder.name/file:part", &sha256_hex(b"colon")).unwrap().0;
            assert_eq!(Path::new(&colon), std::fs::canonicalize(piano.join("samples/folder.name/file:part")).unwrap(), "an ordinary dotted-colon asset path still resolves");
        }
        assert!(failure(&root, &id, "../outside.wav", "").contains("invalid asset path"), "paths cannot leave the library");
        #[cfg(unix)]
        assert!(failure(&root, &id, "samples/escape.wav", "").contains("outside library"), "links cannot leave the library");
        assert!(failure(&root, &id, "samples/missing.wav", "").contains("not found in library"), "missing file reported");
        assert!(failure(&root, "0123456789abcdef", "x.wav", "").contains("is not registered"), "unknown library reported");

        // Identical bytes in another library satisfy a reference with a known hash.
        let saved = sha256_hex(b"C4 audio");
        write(&other.join("C4 copy.wav"), "C4 audio");
        register(&root, &other, None, &[]).unwrap();
        std::fs::remove_file(piano.join("samples/C4.wav")).unwrap();
        assert_eq!(Path::new(&resolve_ref(&root, &id, "samples/C4.wav", &saved).unwrap().0), crate::files::written(&std::fs::canonicalize(other.join("C4 copy.wav")).unwrap()), "content hash finds the same file in another library");
        write(&piano.join("samples/C4.wav"), "edited audio");
        std::fs::remove_file(other.join("C4 copy.wav")).unwrap();
        assert!(failure(&root, &id, "samples/C4.wav", &saved).contains("changed since it was saved"), "an edited file does not satisfy the saved hash");
        std::fs::remove_dir_all(dir).unwrap();
    }

    // An imported file lives in the user library and survives deleting the original, also through a linked data home; registrations persist and are
    // shared by every store on one root.
    #[test]
    fn an_imported_file_outlives_its_original_and_registrations_persist_and_are_shared() {
        let dir = temp("imported");
        let root = dir.join("store");
        write(&dir.join("Downloads/take 1.wav"), "take one");
        let imported = import(&root, &dir.join("Downloads/take 1.wav").to_string_lossy()).unwrap();
        std::fs::remove_dir_all(dir.join("Downloads")).unwrap();
        let (file, _) = resolve_ref(&root, &imported.library, &imported.path, "").unwrap();
        assert!(file.ends_with("take 1.wav") && imported.library == "user", "imported file resolves after the original is deleted");
        // A data home reached through a link (macOS's /var is /private/var) still resolves.
        #[cfg(unix)] // making a link on Windows takes a privilege
        {
            std::fs::create_dir_all(dir.join("real home")).unwrap();
            std::os::unix::fs::symlink(dir.join("real home"), dir.join("linked")).unwrap();
            write(&dir.join("take 2.wav"), "take two");
            let linked = dir.join("linked");
            let second = import(&linked, &dir.join("take 2.wav").to_string_lossy()).unwrap();
            assert!(resolve_ref(&linked, &second.library, &second.path, "").unwrap().0.ends_with("take 2.wav"), "the user library resolves through a linked data home");
        }
        // Registrations persist (every call reads them again) and two writers on one root keep each other's.
        write(&dir.join("A/a.wav"), "a");
        write(&dir.join("B/b.wav"), "b");
        let shared = dir.join("shared");
        let (a, b) = std::thread::scope(|scope| {
            let (a, b) = (scope.spawn(|| register(&shared, &dir.join("A"), None, &[]).unwrap()), scope.spawn(|| register(&shared, &dir.join("B"), None, &[]).unwrap()));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(load_libraries(&shared).keys().cloned().collect::<std::collections::BTreeSet<_>>(), [a.clone(), b].into(), "registrations from separate writers are both kept");
        assert_eq!(resolve_ref(&shared, &a, "a.wav", "").unwrap().1.len(), 64, "a library registered by another writer resolves");
        std::fs::remove_dir_all(dir).unwrap();
    }

    // An asset library staged and moved in whole is registered with the hashes it was given, and no file is read again: one given wrong shows.
    #[test]
    fn a_library_registered_with_its_hashes_given_is_not_read_again() {
        let dir = temp("given");
        let root = dir.join("data/assets");
        write(&dir.join("unpacked/a.wav"), "a");
        write(&dir.join("unpacked/sub/b.wav"), "b");
        let given = sha256_hex(b"not b");
        let files = [("a.wav".to_owned(), sha256_hex(b"a")), ("sub/b.wav".to_owned(), given.clone())];
        register_library(&root, &dir.join("unpacked"), "org.test.staged", "Staged", &files).unwrap();
        let index = load_index(&root, "org.test.staged");
        assert_eq!(index["sub/b.wav"].sha256, given, "registered with the hashes given, no file read again");
        assert_eq!(index["a.wav"].sha256, sha256_hex(b"a"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

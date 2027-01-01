// SPDX-License-Identifier: AGPL-3.0-or-later
//! Backup and restore of the user's own data (RFC 0038, "Backup and restore"; docs/library-archive.md, "Backups"): the
//! library, samples, takes, settings and app data as files named by hash in the package container (container.rs, its folder
//! form), and the signing keys sealed with a passphrase (secrets.rs), or all of it (sealed.rs). Installed packages are listed,
//! not copied: code comes back only through an install, which checks who signed it. A backup is as untrusted as any file:
//! every path must be one a backup holds (`kind`), every byte is checked against its hash before anything here changes, and
//! nothing panics.
//!
//! A restore is staged whole in `<data>/.restore` (restore.rs) and moved into place by the engine's next start, before it
//! opens anything (apply.rs), so a failure or a power cut on the way leaves what is here untouched or finishes the move.
pub mod apply;
pub mod jobs;
mod restore;
mod sealed;
mod secrets;
#[cfg(test)]
mod tests;

pub use restore::{describe, stage};

use crate::rules::{plain_id, safe_path};
use crate::{is_sha256, sha256};
use sealed::Key;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug)]
pub enum Error {
    Canceled,
    /// The passphrase does not open the backup, or its secrets.
    Passphrase,
    /// The whole backup is encrypted, and no passphrase was given.
    Encrypted,
    Failed(String),
}

impl Error {
    fn refused(why: &str) -> Error {
        Error::Failed(format!("not a usable Oscairn backup: {why}"))
    }
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Error {
        match e {
            crate::Error::Refused(why) => Error::refused(&why),
            other => Error::Failed(other.to_string()),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Canceled => f.write_str("canceled"),
            Error::Passphrase => f.write_str("the passphrase does not open this backup"),
            Error::Encrypted => f.write_str("this backup is encrypted: it opens with the passphrase it was made with"),
            Error::Failed(why) => f.write_str(why),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

fn io(path: &Path) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::Failed(format!("{}: {e}", path.display()))
}

/// How far a job is, in bytes, and whether it was asked to end.
#[derive(Default)]
pub struct Progress {
    pub cancel: AtomicBool,
    pub done: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    fn step(&self, bytes: usize) -> Result<()> {
        self.done.fetch_add(bytes as u64, Ordering::Relaxed);
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Canceled);
        }
        Ok(())
    }
}

const FORMAT: &str = "oscairn.backup";
const MAX_MANIFEST: usize = 1 << 20;
const MAX_LISTING: u64 = 64 << 20;
const MAX_FILES: usize = 500_000;
/// The most bytes of one settings file.
const MAX_SETTING: u64 = 4 << 20;

/// Settings in the data folder, and in the configuration folder (the same folder on macOS and Windows).
const DATA_SETTINGS: [&str; 11] = ["audio.json", "capture-buffer", "controllers.json", "keep-tempo", "measurements.json", "output-mirrors.json", "output-mode.json", "scene-select", "take-number", "usb-level", "usb-output-channel"];
const CONFIG_SETTINGS: [&str; 15] = [
    "appearance.txt",
    "apps.json",
    "capture",
    "control-popup.txt",
    "controller-profiles.json",
    "home.json",
    "keyboard.txt",
    "library-view.txt",
    "on-screen-keyboard.txt",
    "routing-view.txt",
    "start.txt",
    "tab-placement.txt",
    "tempo-change.txt",
    "top-bar.json",
    "windows.json",
];
/// Files whose entries are added to the ones here (apply.rs), with where each is in the data folder.
const MERGED_SETTINGS: [(&str, &str); 3] = [("user.json", "library/user.json"), ("trust.json", "trust.json"), ("repositories.json", "repositories.json")];
/// Settings that fit only the model they were made on (RFC 0038, "Restoring").
const MODEL_SETTINGS: [&str; 6] = ["audio.json", "controller-profiles.json", "controllers.json", "measurements.json", "scene-select", "top-bar.json"];
/// The packages a restored backup names and this device lacks, in the data folder until each is installed or they are forgotten.
const WANTED: &str = "restored-packages.json";
/// What the data folder holds that a backup leaves out, known to be caches, logs or what packages installed.
const LEFT_OUT: [&str; 18] = [
    "AppOwners",
    "Apps",
    "AssetLibraries",
    "Libraries",
    "Logs",
    "Moves",
    "Parts",
    "Plugins",
    "Repositories",
    "Types",
    "app-memory.json",
    "factory-reset",
    "packages.json",
    "parameter-revision",
    "preinstalled.json",
    WANTED,
    "runtime",
    "widget-checks.json",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A library item's folder.
    Item,
    Take,
    /// A file of the user's sample library, in a folder named by its hash's first 16 digits.
    Sample,
    /// A sample pack or a waveform: the engine's sample store verifies and takes these in (samples.cpp).
    Pack,
    AppData,
    /// Whose an app's data is.
    AppOwner,
    Theme,
    Setting,
}

/// What a backup's path is, and how many of its parts name the whole that is restored or not; None for a path no backup holds.
fn kind(path: &str) -> Option<(Kind, usize)> {
    if !safe_path(path) {
        return None;
    }
    let parts: Vec<&str> = path.split('/').collect();
    Some(match parts.as_slice() {
        ["Performances" | "Sounds" | "Setlists", _, _, ..] => (Kind::Item, 2),
        ["Items", t, _, _, ..] if plain_id(t) => (Kind::Item, 3),
        ["recordings", _, _, ..] => (Kind::Take, 2),
        ["assets", "user", folder, _] if folder.len() == 16 && folder.bytes().all(|c| c.is_ascii_hexdigit()) => (Kind::Sample, 4),
        ["assets", "samples", name]
            if name.strip_prefix("pack-").and_then(|n| n.strip_suffix(".osp")).is_some_and(|n| n.len() == 6 && n.bytes().all(|c| c.is_ascii_digit())) =>
        {
            (Kind::Pack, 3)
        }
        ["assets", "waveforms", name] if name.strip_suffix(".owf").is_some_and(is_sha256) => (Kind::Pack, 3),
        ["AppData", id, _, ..] if plain_id(id) => (Kind::AppData, 2),
        ["AppOwners", id] if plain_id(id) => (Kind::AppOwner, 2),
        ["themes", id, _, ..] if plain_id(id) => (Kind::Theme, 2),
        ["Settings", name] if DATA_SETTINGS.contains(name) || CONFIG_SETTINGS.contains(name) || MERGED_SETTINGS.iter().any(|m| m.0 == *name) => {
            (Kind::Setting, 2)
        }
        _ => return None,
    })
}

/// A path's first `n` parts.
fn unit(path: &str, n: usize) -> &str {
    path.match_indices('/').nth(n.saturating_sub(1)).and_then(|(at, _)| path.get(..at)).unwrap_or(path)
}

/// A signing key's name, as core/control's keyFile takes it.
fn key_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.starts_with('.') && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

/// A JSON file of at most `most` bytes; None when it is missing, too large or not JSON.
fn read_json(path: &Path, most: u64) -> Option<Value> {
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(most + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > most {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

/// Text of a backup for a reply, whose size is limited: no control characters, 120 characters at most.
fn clipped(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// What was written reaches the drive before what names it does. (Windows: each file as it is written.)
pub fn sync_all() {
    #[cfg(unix)]
    rustix::fs::sync();
}

fn sync_file(_file: &fs::File) -> std::io::Result<()> {
    #[cfg(windows)]
    _file.sync_all()?;
    Ok(())
}

/// A file of our own, never one a link in its place points at (a backup's drive may come from anyone).
fn create_new(path: &Path) -> std::io::Result<fs::File> {
    let _ = fs::remove_file(path);
    fs::File::create_new(path)
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io(folder))?;
    }
    create_new(&temporary).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all())).map_err(io(&temporary))?;
    fs::rename(&temporary, path).map_err(io(path))
}

/// The configuration folder, as core's configurationFolder and the UI's config_dir have it.
pub fn config_home() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(folder) = var("OSCAIRN_CONFIG_HOME") {
        return Some(folder);
    }
    if cfg!(windows) {
        return Some(var("APPDATA")?.join("Oscairn"));
    }
    if cfg!(target_os = "macos") {
        return Some(var("HOME")?.join("Library/Application Support/Oscairn"));
    }
    Some(var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?.join("Oscairn"))
}

struct Source {
    path: String,
    from: PathBuf,
}

/// What of this device a backup takes, and what it says it left out.
struct Collected {
    files: Vec<Source>,
    left_out: Vec<String>,
}

impl Collected {
    fn skip(&mut self, what: String) {
        if self.left_out.len() < 100 {
            self.left_out.push(clipped(&what));
        }
    }

    /// Every file under `from`, as `to/...`. Links and hidden files are left out: a hidden folder is a save in progress.
    fn tree(&mut self, from: &Path, to: &str) -> Result<()> {
        let entries = match fs::read_dir(from) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io(from)(e)),
        };
        for entry in entries {
            let entry = entry.map_err(io(from))?;
            let file_type = entry.file_type().map_err(io(from))?;
            let name = entry.file_name();
            let path = format!("{to}/{}", name.to_string_lossy());
            if file_type.is_dir() && safe_path(&path) && name.to_str().is_some() {
                self.tree(&entry.path(), &path)?;
            } else if file_type.is_file() && name.to_str().is_some() && kind(&path).is_some() {
                self.files.push(Source { path, from: entry.path() });
            } else if !name.to_string_lossy().starts_with('.') || (to.starts_with("AppData/") && name != ".DS_Store") {
                self.skip(path);
            }
        }
        Ok(())
    }

    fn setting(&mut self, from: PathBuf, name: &str) {
        match fs::symlink_metadata(&from) {
            Ok(m) if m.is_file() && m.len() <= MAX_SETTING => self.files.push(Source { path: format!("Settings/{name}"), from }),
            Ok(_) => self.skip(name.to_owned()), // a link, or more than a restore takes
            Err(_) => {}
        }
    }
}

fn collect(home: &Path, config: Option<&Path>) -> Result<Collected> {
    let mut out = Collected { files: Vec::new(), left_out: Vec::new() };
    let trees = ["Performances", "Sounds", "Setlists", "Items", "recordings", "AppData", "AppOwners", "assets/user", "assets/samples", "assets/waveforms"];
    for tree in trees {
        out.tree(&home.join(tree), tree)?;
    }
    for name in DATA_SETTINGS {
        out.setting(home.join(name), name);
    }
    for (name, at) in MERGED_SETTINGS {
        out.setting(home.join(at), name);
    }
    if let Some(config) = config {
        for name in CONFIG_SETTINGS {
            out.setting(config.join(name), name);
        }
        out.tree(&config.join("themes"), "themes")?;
    }
    // A file a later version keeps here and this list does not know is said, never silently missing.
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let known = name.starts_with('.')
            || trees.iter().any(|t| t.split('/').next() == Some(name.as_str()))
            || ["Keys", "library", "themes", "trust.json", "repositories.json"].contains(&name.as_str())
            || DATA_SETTINGS.contains(&name.as_str())
            || CONFIG_SETTINGS.contains(&name.as_str())
            || LEFT_OUT.contains(&name.as_str());
        if !known {
            out.skip(name);
        }
    }
    // Folders used where they are: their files are the user's, elsewhere.
    for line in fs::read_to_string(home.join("assets/libraries.tsv")).unwrap_or_default().lines() {
        let mut fields = line.split('\t');
        if let (Some(id), _, Some(path)) = (fields.next(), fields.next(), fields.next()) {
            if id != "user" && !Path::new(path).starts_with(home.join("AssetLibraries")) {
                out.skip(format!("the sample folder {path}"));
            }
        }
    }
    for folder in list(&read_json(&home.join("library/user.json"), MAX_SETTING).unwrap_or_default(), "folders").filter_map(Value::as_str) {
        out.skip(format!("the folder {folder}"));
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The packages installed here, and the libraries installed before packages were recorded: `{id,name,version,repository}`.
fn packages(home: &Path) -> Vec<Value> {
    let recorded = read_json(&home.join("packages.json"), 16 << 20).unwrap_or_default();
    let mut out: Vec<Value> = list(&recorded, "packages")
        .map(|p| json!({"id": text(p, "id"), "name": text(p, "name"), "version": text(p, "version"), "repository": text(p, "repository")}))
        .collect();
    let parts: HashSet<String> = list(&recorded, "packages").flat_map(|p| list(p, "parts").map(|q| text(q, "id")).chain([text(p, "id")])).collect();
    for entry in fs::read_dir(home.join("Libraries")).into_iter().flatten().flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        if !id.starts_with('.') && !parts.contains(&id) {
            let name = read_json(&entry.path().join("library.json"), 16 << 20).map(|l| text(&l, "name")).unwrap_or_default();
            out.push(json!({"id": id, "name": name, "version": "", "repository": ""}));
        }
    }
    out.truncate(2000);
    out
}

/// Those of `named`, a backup's or `WANTED`'s, that are not installed here, at most 300, as untrusted as the backup was. An
/// address too long to be one is left empty: no known source.
fn missing(home: &Path, named: &Value) -> Vec<Value> {
    let here: HashSet<String> = packages(home).iter().map(|p| text(p, "id")).collect();
    let mut seen = HashSet::new();
    list(named, "packages")
        .filter(|p| {
            let id = text(p, "id");
            plain_id(&id) && !here.contains(&id) && seen.insert(id)
        })
        .take(300)
        .map(|p| {
            let repository = Some(text(p, "repository")).filter(|r| r.len() <= 1000 && !r.chars().any(char::is_control)).unwrap_or_default();
            json!({"id": text(p, "id"), "name": clipped(&text(p, "name")), "version": clipped(&text(p, "version")), "repository": repository})
        })
        .collect()
}

/// The packages the last restore named and this device still lacks: `{packages}`. One installed since is forgotten, so
/// removing it later does not bring it back; all are when `forget`.
fn wanted(home: &Path, forget: bool) -> Result<Value> {
    let file = home.join(WANTED);
    let Some(kept) = read_json(&file, MAX_SETTING) else { return Ok(json!({"packages": []})) };
    let left = json!({"packages": if forget { Vec::new() } else { missing(home, &kept) }});
    if list(&left, "packages").next().is_none() {
        fs::remove_file(&file).map_err(io(&file))?;
    } else if left != kept {
        write_atomically(&file, left.to_string().as_bytes())?;
    }
    Ok(left)
}

/// Reads `from` whole through `each`; its SHA-256 and size.
fn hashed(from: &Path, mut each: impl FnMut(&[u8]) -> Result<()>) -> Result<(String, u64)> {
    let mut file = fs::File::open(from).map_err(io(from))?;
    let (mut hash, mut size, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
    loop {
        let n = file.read(&mut buf).map_err(io(from))?;
        if n == 0 {
            return Ok((crate::hex(&hash.finalize()), size));
        }
        let bytes = buf.get(..n).unwrap_or_default();
        hash.update(bytes);
        size += n as u64;
        each(bytes)?;
    }
}

/// The files of a folder by their path in it and size, or a file as "" and its size; None when they cannot be read.
fn sizes(root: &Path) -> Option<Vec<(String, u64)>> {
    let meta = fs::symlink_metadata(root).ok()?;
    if meta.is_file() {
        return Some(vec![(String::new(), meta.len())]);
    }
    crate::write::files(root).ok()?.into_iter().map(|f| fs::metadata(root.join(&f)).ok().map(|m| (f, m.len()))).collect()
}

fn blob_path(folder: &Path, sha256: &str) -> PathBuf {
    folder.join("blobs").join(sha256.get(..2).unwrap_or_default()).join(sha256)
}

/// Where a blob is written: its folder made, and refused as a link, which would lead out of the backup.
fn new_blob(folder: &Path, sha256: &str) -> Result<PathBuf> {
    let path = blob_path(folder, sha256);
    for dir in [Some(folder.join("blobs").as_path()), path.parent()].into_iter().flatten() {
        fs::create_dir_all(dir).map_err(io(dir))?;
        if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err(Error::Failed(format!("{} is a link, not a folder of a backup", dir.display())));
        }
    }
    Ok(path)
}

/// The name of the blob with these contents: their hash, or what an encrypted backup's key makes of it.
fn blob_name(key: Option<&Key>, sha256: &str) -> String {
    key.map_or_else(|| sha256.to_owned(), |k| k.name(sha256))
}

/// `bytes` as a blob of the backup.
fn put_bytes(folder: &Path, key: Option<&Key>, bytes: &[u8]) -> Result<Value> {
    let sha = sha256(bytes);
    let to = new_blob(folder, &blob_name(key, &sha))?;
    match key {
        None => write_atomically(&to, bytes)?,
        Some(key) => {
            let (mut sealer, mut sealed) = (key.sealer(&sha), Vec::new());
            sealer.write(bytes, &mut sealed).and_then(|()| sealer.finish(&mut sealed)).map_err(io(&to))?;
            write_atomically(&to, &sealed)?;
        }
    }
    Ok(json!({"sha256": sha, "size": bytes.len()}))
}

/// A file as a blob, written only when the backup does not hold it yet. One changed while it is read is read again.
/// shortcut: a blob is one file, so a FAT32 drive refuses one over 4 GiB; chunk them as write.rs does if takes grow so long.
fn put_file(folder: &Path, key: Option<&Key>, from: &Path, progress: &Progress, written: &mut u64) -> Result<(String, u64)> {
    let before = progress.done.load(Ordering::Relaxed);
    for _ in 0..3 {
        progress.done.store(before, Ordering::Relaxed);
        let (sha, size) = hashed(from, |bytes| progress.step(bytes.len()))?;
        let to = new_blob(folder, &blob_name(key, &sha))?;
        let held = if key.is_some() { sealed::sealed_size(size) } else { size };
        // The drive's copy may have gone bad since: it is read again, as its size alone says nothing.
        let wanted = |_: &[u8]| if progress.cancel.load(Ordering::Relaxed) { Err(crate::Error::Other(String::new())) } else { Ok(()) };
        let good = |to: &Path| match key {
            Some(key) => key.open(to, &sha, size, wanted).is_ok(),
            None => hashed(to, |bytes| Ok(wanted(bytes)?)).is_ok_and(|(held, _)| held == sha),
        };
        if fs::symlink_metadata(&to).is_ok_and(|m| m.is_file() && m.len() == held) && good(&to) {
            return Ok((sha, size));
        }
        let partial = to.with_file_name(".partial");
        let mut out = create_new(&partial).map_err(io(&partial))?;
        let mut sealer = key.map(|k| k.sealer(&sha));
        let copied = hashed(from, |bytes| {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(Error::Canceled);
            }
            match &mut sealer {
                Some(s) => s.write(bytes, &mut out),
                None => out.write_all(bytes),
            }
            .map_err(io(&partial))
        })?;
        if let Some(s) = sealer {
            s.finish(&mut out).map_err(io(&partial))?;
        }
        sync_file(&out).map_err(io(&partial))?;
        drop(out);
        if copied.0 == sha {
            fs::rename(&partial, &to).map_err(io(&to))?;
            *written += size;
            return Ok((sha, size));
        }
    }
    Err(Error::Failed(format!("{} kept changing while it was backed up; try again", from.display())))
}

fn is_backup(folder: &Path) -> bool {
    read_json(&folder.join("library.json"), MAX_MANIFEST as u64).is_some_and(|m| text(&m, "format") == FORMAT)
}

pub struct Request<'a> {
    pub home: &'a Path,
    pub config: Option<&'a Path>,
    /// An earlier backup, which is brought up to date, or a folder to make a new one in.
    pub folder: &'a Path,
    /// The device profile's ID: its model's settings are restored only onto the same.
    pub profile: &'a str,
    /// With one, the signing keys go in, sealed with it.
    pub passphrase: Option<&'a str>,
    /// Everything is sealed with the passphrase, not the signing keys alone.
    pub encrypt: bool,
}

/// Writes the backup: `{folder,files,bytes,written,keys,leftOut,packages}`. Its manifest is replaced last, whole, so an
/// earlier backup that is brought up to date stays readable until the new one is complete.
pub fn write(r: &Request, progress: &Progress) -> Result<Value> {
    // Canonical only to compare: on Windows that form is not one to show or give back.
    let real = |p: &Path| fs::canonicalize(p).map_err(io(p));
    if real(r.folder)?.starts_with(real(r.home)?) {
        return Err(Error::Failed("a backup goes outside Oscairn's own data folder".into()));
    }
    let chosen = r.folder.to_owned();
    let update = is_backup(&chosen);
    let earlier = if update { restore::sealed_in(&chosen)? } else { None };
    // Before anything is written: a drive that holds an encrypted backup never gets the same in the open.
    let key = match (r.encrypt, earlier) {
        (false, None) => None,
        (false, Some(_)) => return Err(Error::Failed("the backup in this folder is encrypted: encrypt this one too, or choose another folder".into())),
        (true, None) => Some(Key::random()?),
        (true, Some(sealed)) => Some(restore::unseal(r.passphrase.unwrap_or_default(), &sealed)?.0),
    };
    let folder = if update {
        chosen
    } else {
        let name = |n: u32| chosen.join(if n < 2 { "Oscairn Backup".to_owned() } else { format!("Oscairn Backup {n}") });
        let folder = (1..).map(name).find(|f| fs::symlink_metadata(f).is_err()).unwrap_or_else(|| name(1));
        fs::create_dir(&folder).map_err(io(&folder))?;
        folder
    };
    let result = fill(r, &folder, key.as_ref(), progress);
    if result.is_err() && !update {
        let _ = fs::remove_dir_all(&folder); // made above, and holding no whole backup
    }
    result
}

fn fill(r: &Request, folder: &Path, key: Option<&Key>, progress: &Progress) -> Result<Value> {
    let Collected { files, left_out } = collect(r.home, r.config)?;
    if files.len() > MAX_FILES {
        return Err(Error::Failed(format!("more than {MAX_FILES} files to back up")));
    }
    let bytes: u64 = files.iter().map(|f| fs::metadata(&f.from).map_or(0, |m| m.len())).sum();
    progress.total.store(bytes, Ordering::Relaxed);
    let (mut listing, mut written, mut kept) = (String::new(), 0, HashSet::new());
    for f in &files {
        let (sha, size) = put_file(folder, key, &f.from, progress, &mut written)?;
        listing += &format!("{sha} {size} {}\n", f.path);
        kept.insert(blob_name(key, &sha));
    }
    let listed = put_bytes(folder, key, listing.as_bytes())?;
    kept.insert(blob_name(key, &text(&listed, "sha256")));
    let mut manifest = json!({
        "format": FORMAT, "version": 1, "profile": r.profile, "platform": crate::rules::platform(), "files": listed, "packages": packages(r.home), "leftOut": left_out,
    });
    let mut keys = 0;
    if let Some(passphrase) = r.passphrase {
        let found = signing_keys(r.home)?;
        keys = found.len();
        let sealed = put_bytes(folder, key, &secrets::seal(passphrase, json!({"keys": found}).to_string().into_bytes())?)?;
        kept.insert(blob_name(key, &text(&sealed, "sha256")));
        if let Some(m) = manifest.as_object_mut() {
            m.insert("secrets".into(), sealed);
        }
    }
    let mut out = manifest.to_string();
    if out.len() > MAX_MANIFEST {
        return Err(Error::Failed("too many packages to list in a backup".into()));
    }
    if let Some(key) = key {
        let contents = json!({"key": key.hex(), "manifest": manifest}).to_string().into_bytes();
        let sealed = put_bytes(folder, None, &secrets::seal(r.passphrase.unwrap_or_default(), contents)?)?;
        kept.insert(text(&sealed, "sha256"));
        out = json!({"format": FORMAT, "version": 1, "sealed": sealed}).to_string();
    }
    sync_all();
    write_atomically(&folder.join("library.json"), out.as_bytes())?;
    sync_all();
    prune(folder, &kept);
    Ok(json!({"folder": folder.to_string_lossy(), "files": files.len(), "bytes": bytes, "written": written, "keys": keys, "leftOut": manifest.get("leftOut")}))
}

/// The signing keys here, by name.
fn signing_keys(home: &Path) -> Result<serde_json::Map<String, Value>> {
    let mut out = serde_json::Map::new();
    for entry in fs::read_dir(home.join("Keys")).into_iter().flatten().flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".key").filter(|n| key_name(n)) else { continue };
        let mut contents = String::new();
        fs::File::open(entry.path()).map_err(io(&entry.path()))?.take(256).read_to_string(&mut contents).map_err(io(&entry.path()))?;
        out.insert(name.to_owned(), contents.into());
    }
    Ok(out)
}

/// Removes the blobs an earlier backup held and this one does not name.
fn prune(folder: &Path, kept: &HashSet<String>) {
    for shelf in fs::read_dir(folder.join("blobs")).into_iter().flatten().flatten().filter(|s| s.file_type().is_ok_and(|t| t.is_dir())) {
        for blob in fs::read_dir(shelf.path()).into_iter().flatten().flatten() {
            let name = blob.file_name().to_string_lossy().into_owned();
            if name == ".partial" || (is_sha256(&name) && !kept.contains(&name)) {
                let _ = fs::remove_file(blob.path());
            }
        }
    }
}

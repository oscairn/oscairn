// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading a backup and staging it: everything is checked and copied into `<data>/.restore/files` first, by the backup's own
//! paths; `ready.json`, written last, is what makes the next start move it into place (apply.rs).
use super::*;
use crate::container::Container;

pub(super) const STAGE: &str = ".restore";
/// Room left on the drive when a backup is staged.
const SPARE: u64 = 256 << 20;

struct File {
    path: String,
    sha256: String,
    size: u64,
    kind: Kind,
}

struct Backup {
    folder: PathBuf,
    container: Container,
    /// What opens the blobs of an encrypted one.
    key: Option<Key>,
    manifest: Value,
    files: Vec<File>,
}

/// The size of a blob the manifest names, at most `most`.
fn size_of(named: &Value, most: u64) -> Result<u64> {
    named.get("size").and_then(Value::as_u64).filter(|n| *n <= most).ok_or_else(|| Error::refused("a listing or its secrets are missing or too large"))
}

/// The container and its manifest, checked to be a backup's.
fn manifest_of(folder: &Path) -> Result<(Container, Value)> {
    let container = Container::open(folder)?;
    if container.manifest().len() > MAX_MANIFEST {
        return Err(Error::refused("its manifest is too large"));
    }
    let manifest: Value = serde_json::from_slice(container.manifest()).map_err(|_| Error::refused("its manifest is not JSON"))?;
    if text(&manifest, "format") != FORMAT {
        return Err(Error::refused("it is something else, a package perhaps"));
    }
    if manifest.get("version") != Some(&1.into()) {
        return Err(Error::Failed("this backup was made by a newer Oscairn; update this one first".into()));
    }
    Ok((container, manifest))
}

/// The key and manifest an encrypted backup holds, still sealed; None: it is not encrypted.
fn sealed_of(container: &Container, manifest: &Value) -> Result<Option<Vec<u8>>> {
    let Some(named) = manifest.get("sealed") else { return Ok(None) };
    Ok(Some(container.blob_bytes(&text(named, "sha256"), size_of(named, secrets::MAX)?)?))
}

pub(super) fn sealed_in(folder: &Path) -> Result<Option<Vec<u8>>> {
    let (container, manifest) = manifest_of(folder)?;
    sealed_of(&container, &manifest)
}

/// The key of an encrypted backup and its manifest.
pub(super) fn unseal(passphrase: &str, sealed: &[u8]) -> Result<(Key, Value)> {
    let damaged = || Error::refused("its manifest is damaged");
    let opened: Value = serde_json::from_slice(&secrets::open(passphrase, sealed)?).map_err(|_| damaged())?;
    let key = Key::from_hex(&text(&opened, "key")).ok_or_else(damaged)?;
    Ok((key, opened.get("manifest").cloned().ok_or_else(damaged)?))
}

fn open(folder: &Path, passphrase: Option<&str>) -> Result<Backup> {
    let (container, manifest) = manifest_of(folder)?;
    let (key, manifest) = match sealed_of(&container, &manifest)? {
        None => (None, manifest),
        Some(sealed) => {
            let (key, manifest) = unseal(passphrase.ok_or(Error::Encrypted)?, &sealed)?;
            (Some(key), manifest)
        }
    };
    let mut b = Backup { folder: folder.to_owned(), container, key, manifest, files: Vec::new() };
    let listing = String::from_utf8(b.named("files", MAX_LISTING)?).map_err(|_| Error::refused("its listing is not text"))?;
    let (mut files, mut seen) = (Vec::new(), HashSet::new());
    for line in listing.lines() {
        let mut fields = line.splitn(3, ' ');
        let (Some(sha), Some(size), Some(path)) = (fields.next(), fields.next(), fields.next()) else { return Err(Error::refused("its listing is damaged")) };
        let (Some((kind, _)), Ok(size)) = (kind(path), size.parse::<u64>()) else { return Err(Error::refused(&format!("a file no backup holds: {path:?}"))) };
        if !is_sha256(sha) || !seen.insert(path) || files.len() >= MAX_FILES {
            return Err(Error::refused(&format!("its listing is damaged at {path:?}")));
        }
        if kind == Kind::Setting && size > MAX_SETTING {
            return Err(Error::refused(&format!("settings that are too large: {path}")));
        }
        if kind == Kind::Sample && path.split('/').nth(2) != sha.get(..16) {
            return Err(Error::refused(&format!("a sample that is not where its hash says: {path}")));
        }
        files.push(File { path: path.to_owned(), sha256: sha.to_owned(), size, kind });
    }
    b.files = files;
    Ok(b)
}

impl Backup {
    /// `Container::blob`, of what an encrypted backup holds too.
    fn blob(&self, sha256: &str, size: u64, sink: impl FnMut(&[u8]) -> crate::Result<()>) -> crate::Result<()> {
        match &self.key {
            None => self.container.blob(sha256, size, sink),
            Some(key) => key.open(&blob_path(&self.folder, &key.name(sha256)), sha256, size, sink),
        }
    }

    fn bytes(&self, sha256: &str, size: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.blob(sha256, size, |d| {
            out.extend_from_slice(d);
            Ok(())
        })?;
        Ok(out)
    }

    /// The blob the manifest names in `field`, of at most `most` bytes.
    fn named(&self, field: &str, most: u64) -> Result<Vec<u8>> {
        let named = self.manifest.get(field).unwrap_or(&Value::Null);
        self.bytes(&text(named, "sha256"), size_of(named, most)?)
    }

    /// A settings file of the backup, read.
    fn setting(&self, name: &str) -> Result<Value> {
        let path = format!("Settings/{name}");
        let Some(f) = self.files.iter().find(|f| f.path == path) else { return Ok(Value::Null) };
        serde_json::from_slice(&self.bytes(&f.sha256, f.size)?).map_err(|_| Error::refused(&format!("its {name} is damaged")))
    }

    /// Settings of another model's, which stay in the backup.
    fn other_model(&self, profile: &str) -> bool {
        text(&self.manifest, "profile") != profile
    }
}

fn model_setting(f: &File) -> bool {
    f.path.strip_prefix("Settings/").is_some_and(|n| MODEL_SETTINGS.contains(&n))
}

/// What a backup holds, for its review before a restore. Its files' hashes are checked by `stage`, before anything changes.
pub fn describe(home: &Path, folder: &Path, profile: &str, passphrase: Option<&str>) -> Result<Value> {
    let b = open(folder, passphrase)?;
    let units = |wanted: Kind| {
        let mut out: Vec<&str> = b.files.iter().filter(|f| f.kind == wanted).filter_map(|f| kind(&f.path).map(|(_, n)| unit(&f.path, n))).collect();
        out.dedup(); // the listing is written in path order
        out
    };
    let items = units(Kind::Item);
    let count = |root: &str| items.iter().filter(|i| i.starts_with(root)).count();
    let here: HashSet<String> = packages(home).iter().map(|p| text(p, "id")).collect();
    let said = |p: &Value, key: &str| clipped(&text(p, key));
    // shortcut: a reply is at most 1 MiB, so the first 300 packages are said; page them if anyone installs more.
    let packages: Vec<Value> = list(&b.manifest, "packages").take(300).map(|p| json!({"id": said(p, "id"), "name": said(p, "name"), "version": said(p, "version"), "repository": said(p, "repository"), "here": here.contains(&text(p, "id"))})).collect();
    let (trusted, repositories) = reviewed(&b)?;
    let skipped: Vec<&str> =
        if b.other_model(profile) { b.files.iter().filter(|f| model_setting(f)).filter_map(|f| f.path.strip_prefix("Settings/")).collect() } else { vec![] };
    Ok(json!({
        "folder": folder.to_string_lossy(),
        "profile": said(&b.manifest, "profile"), "platform": said(&b.manifest, "platform"),
        "performances": count("Performances/"), "sounds": count("Sounds/"), "setlists": count("Setlists/"), "items": count("Items/"),
        "takes": units(Kind::Take).len(), "samples": b.files.iter().filter(|f| matches!(f.kind, Kind::Sample | Kind::Pack)).count(),
        "apps": units(Kind::AppData).len(), "settings": b.files.iter().filter(|f| f.kind == Kind::Setting).count(),
        "bytes": b.files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size)),
        "packages": packages, "secrets": b.manifest.get("secrets").is_some(), "otherModel": skipped,
        "trusted": trusted.iter().map(|k| format!("{} ({}: {})", said(k, "name"), crate::signing::key_id(&text(k, "key")), apply::scope(k).join(", "))).collect::<Vec<_>>(),
        "repositories": repositories.iter().map(|r| format!("{} ({})", said(r, "address"), crate::signing::key_id(&text(r, "key")))).collect::<Vec<_>>(),
        "leftOut": list(&b.manifest, "leftOut").filter_map(Value::as_str).take(100).map(clipped).collect::<Vec<_>>(),
    }))
}

/// The most trusted keys or repositories a backup may add: its review says every one, and a reply is limited.
const MOST_REVIEWED: usize = 100;

/// The trusted keys and repositories a restore would add, all of them, as its review says them: a backup with more is refused.
fn reviewed(b: &Backup) -> Result<(Vec<Value>, Vec<Value>)> {
    let (trust, repositories) = (b.setting("trust.json")?, b.setting("repositories.json")?);
    let trusted: Vec<Value> = list(&trust, "keys").filter(|k| k["revoked"] != true && apply::trusted_entry(k)).cloned().collect();
    let added: Vec<Value> = list(&repositories, "added").filter(|r| apply::added_entry(r)).cloned().collect();
    if trusted.len() > MOST_REVIEWED || added.len() > MOST_REVIEWED {
        return Err(Error::refused(&format!("it trusts more than {MOST_REVIEWED} keys or repositories")));
    }
    Ok((trusted, added))
}

pub struct Restore<'a> {
    pub home: &'a Path,
    pub folder: &'a Path,
    pub profile: &'a str,
    /// Settings and app data here are replaced by the backup's; else only what is missing here is added.
    pub settings: bool,
    /// Opens an encrypted backup, and the signing keys; a wrong one restores nothing.
    pub passphrase: Option<&'a str>,
    /// The signing keys are restored too, when there is a passphrase.
    pub keys: bool,
}

/// Checks the whole backup and stages it for the next start: `{files,keys,restart}`. Nothing outside `.restore` changes, and
/// nothing is left there on a failure.
pub fn stage(r: &Restore, progress: &Progress) -> Result<Value> {
    let b = open(r.folder, r.passphrase)?;
    reviewed(&b)?; // what its review would refuse to say in full is not restored
    let keys = match r.passphrase.filter(|_| r.keys) {
        Some(passphrase) => keys_of(&secrets::open(passphrase, &b.named("secrets", secrets::MAX)?)?)?,
        None => Vec::new(),
    };
    let other = b.other_model(r.profile);
    let mut units: std::collections::BTreeMap<&str, Vec<&File>> = std::collections::BTreeMap::new();
    for f in b.files.iter().filter(|f| !(other && model_setting(f))) {
        units.entry(kind(&f.path).map_or(f.path.as_str(), |(_, n)| unit(&f.path, n))).or_default().push(f);
    }
    // Only what is not here already: the next start then has no long takes or sample packs to compare.
    let files: Vec<&File> = units.into_iter().filter(|(unit, files)| !here(&r.home.join(unit), unit, files, progress)).flat_map(|(_, files)| files).collect();
    if progress.cancel.load(Ordering::Relaxed) {
        return Err(Error::Canceled);
    }
    let bytes = files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size));
    progress.total.store(bytes, Ordering::Relaxed);
    if crate::space::available(r.home).is_some_and(|room| bytes.saturating_add(SPARE) > room) {
        return Err(Error::Failed("not enough room on this device for the backup".into()));
    }
    let stage = r.home.join(STAGE);
    discard(&stage)?;
    let wanted = missing(r.home, &b.manifest);
    let staged = fill(&b, &files, &keys, &stage, progress).and_then(|()| {
        if !wanted.is_empty() {
            write_atomically(&stage.join(WANTED), json!({"packages": wanted}).to_string().as_bytes())?;
        }
        sync_all();
        write_atomically(&stage.join("ready.json"), json!({"settings": r.settings}).to_string().as_bytes())
    });
    if let Err(e) = staged {
        let _ = discard(&stage);
        return Err(e);
    }
    sync_all();
    Ok(json!({"files": files.len(), "keys": keys.len(), "restart": true}))
}

/// Whether an item, take or sample is here just as the backup has it. (Settings and app data are the next start's to decide.)
fn here(at: &Path, unit: &str, files: &[&File], progress: &Progress) -> bool {
    match files.first().map(|f| f.kind) {
        Some(Kind::Sample) => return fs::symlink_metadata(at).is_ok(), // its folder is named by its hash
        Some(Kind::Item | Kind::Take | Kind::Pack) => {}
        _ => return false,
    }
    let name = |f: &File| f.path.get(unit.len()..).unwrap_or_default().trim_start_matches('/').to_owned();
    let mut listed: Vec<(String, u64)> = files.iter().map(|f| (name(f), f.size)).collect();
    listed.sort();
    sizes(at).is_some_and(|mut s| {
        s.sort();
        s == listed
    }) && files.iter().all(|f| {
        let canceled = |_: &[u8]| if progress.cancel.load(Ordering::Relaxed) { Err(Error::Canceled) } else { Ok(()) };
        hashed(&(if name(f).is_empty() { at.to_owned() } else { at.join(name(f)) }), canceled).is_ok_and(|(sha, _)| sha == f.sha256)
    })
}

pub(super) fn discard(stage: &Path) -> Result<()> {
    // The mark first, so what is cut short here is never taken for a whole restore.
    for gone in [fs::remove_file(stage.join("ready.json")), fs::remove_dir_all(stage)] {
        match gone {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(stage)(e)),
            _ => {}
        }
    }
    Ok(())
}

fn fill(b: &Backup, files: &[&File], keys: &[(String, String)], stage: &Path, progress: &Progress) -> Result<()> {
    let root = stage.join("files");
    fs::create_dir_all(&root).map_err(io(&root))?;
    for f in files {
        let to = root.join(&f.path);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(io(parent))?;
        }
        let mut out = fs::OpenOptions::new().write(true).create_new(true).open(&to).map_err(io(&to))?;
        b.blob(&f.sha256, f.size, |bytes| {
            progress.step(bytes.len()).map_err(|_| crate::Error::Other(String::new()))?;
            out.write_all(bytes).map_err(|e| crate::Error::io(e, &to))
        })
        .map_err(|e| if progress.cancel.load(Ordering::Relaxed) { Error::Canceled } else { e.into() })?;
        sync_file(&out).map_err(io(&to))?;
    }
    for (name, contents) in keys {
        let to = root.join("Keys").join(format!("{name}.key"));
        fs::create_dir_all(root.join("Keys")).map_err(io(&to))?;
        if crate::signing::write_private_file(&to, contents.as_bytes()) != Some(true) {
            return Err(Error::Failed(format!("the signing key {name} could not be written")));
        }
    }
    Ok(())
}

/// The signing keys in the opened secrets, each one a key file's name and text.
fn keys_of(opened: &[u8]) -> Result<Vec<(String, String)>> {
    let damaged = || Error::refused("its signing keys are damaged");
    let v: Value = serde_json::from_slice(opened).map_err(|_| damaged())?;
    let keys = v.get("keys").and_then(Value::as_object).ok_or_else(damaged)?;
    keys.iter()
        .map(|(name, contents)| {
            let contents = contents.as_str().filter(|c| c.starts_with("oscairn-key-1\n") && c.len() <= 256).ok_or_else(damaged)?;
            if key_name(name) {
                Ok((name.clone(), contents.to_owned()))
            } else {
                Err(damaged())
            }
        })
        .collect()
}

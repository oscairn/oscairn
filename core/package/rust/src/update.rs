// SPDX-License-Identifier: AGPL-3.0-or-later
//! System updates (RFC 0028, "The update package"): a package's container and signing with a manifest of
//! its own, format `oscairn.update`, naming the release, the one device it is for, and each file of the
//! system image. Untrusted until its signature is by a key the device trusts for updates; nothing in the
//! manifest is read before that. This reads and writes the file; putting it on a device is #218's.
use crate::json::{parse, Obj};
use crate::rules::plain_id;
use crate::signing::{key_id, update_message, Key};
use crate::write::{sha256_file, signature_over, Json};
use crate::zip::Writer;
use crate::{is_sha256, refused, Container, Error, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_MANIFEST: usize = 64 << 10;
pub const MAX_FILES: usize = 16;
/// The most bytes an update's files hold together.
pub const MAX_SIZE: u64 = 16 << 30;

/// One file of the system image. What it is written to is the device's to know, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub release: String,
    /// The device profile's ID (RFC 0024).
    pub device: String,
    pub files: Vec<File>,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        if bytes.len() > MAX_MANIFEST {
            return Err(refused("the update's manifest is over 64 KiB"));
        }
        let v = parse(bytes, 4).map_err(|e| refused(format!("the update's manifest is not valid JSON: {e}")))?;
        let o = Obj::new(&v, "the update's manifest", &["format", "version", "release", "device", "files"])?;
        if o.str("format")? != "oscairn.update" {
            return Err(refused("it is not a system update"));
        }
        if o.u64("version")? != 1 {
            return Err(refused("a system update of a version this Oscairn does not read"));
        }
        let (release, device) = (o.str("release")?.to_owned(), o.str("device")?.to_owned());
        if !plain_id(&release) {
            return Err(refused("the update's release is wrong"));
        }
        // A profile ID, as docs/profile.schema.json has it.
        if device.is_empty() || device.len() > 256 || !device.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')) {
            return Err(refused("the update's device is not a device profile's ID"));
        }
        let list = o.array("files")?;
        if list.is_empty() || list.len() > MAX_FILES {
            return Err(refused("an update with no files or more than 16"));
        }
        let (mut files, mut names, mut total) = (Vec::new(), BTreeSet::new(), 0u64);
        for f in list {
            let o = Obj::new(f, "an update's file", &["name", "sha256", "size"])?;
            let file = File { name: o.str("name")?.to_owned(), sha256: o.str("sha256")?.to_owned(), size: o.u64("size")? };
            if !plain_id(&file.name) || !is_sha256(&file.sha256) || file.size == 0 {
                return Err(refused("an update's file whose name, SHA-256 or size is wrong"));
            }
            if !names.insert(file.name.clone()) {
                return Err(refused(format!("an update's file twice: {}", file.name)));
            }
            total = total.checked_add(file.size).filter(|t| *t <= MAX_SIZE).ok_or_else(|| refused("the update's files are over 16 GiB"))?;
            files.push(file);
        }
        Ok(Manifest { release, device, files })
    }

    fn json(&self) -> String {
        let s = |t: &str| Json::Str(t.to_owned());
        let files = self.files.iter().map(|f| Json::Obj(vec![("name", s(&f.name)), ("sha256", s(&f.sha256)), ("size", Json::Num(f.size))]));
        let top = vec![
            ("format", s("oscairn.update")),
            ("version", Json::Num(1)),
            ("release", s(&self.release)),
            ("device", s(&self.device)),
            ("files", Json::Arr(files.collect())),
        ];
        Json::Obj(top).text() + "\n"
    }
}

/// An update signed by a trusted key, for this device, holding exactly the files its manifest lists.
pub struct Update {
    pub manifest: Manifest,
    /// The public key that signed it, one of those `open` was given.
    pub key: String,
    container: Container,
}

impl Update {
    /// Opens an update for `device`, signed by one of `trusted`: public keys trusted for system updates,
    /// which a key trusted for packages is not. The files' bytes are checked as `read` streams them.
    pub fn open(path: &Path, device: &str, trusted: &[String]) -> Result<Update> {
        let container = Container::open(path)?;
        let sig = container.signature().ok_or_else(|| refused("the update is not signed"))?;
        let signature = crate::manifest::read_signature_over(sig, &update_message(container.manifest()))?;
        if !trusted.contains(&signature.key) {
            return Err(refused(format!("the update is signed by a key this device does not trust for updates: {}", key_id(&signature.key))));
        }
        let manifest = Manifest::parse(container.manifest())?;
        if manifest.device != device {
            return Err(refused(format!("the update is for another device: {}", manifest.device)));
        }
        let listed: BTreeSet<(String, u64)> = manifest.files.iter().map(|f| (f.sha256.clone(), f.size)).collect();
        if listed != container.zip_blobs().into_iter().collect() {
            return Err(refused("the update does not hold exactly the files its manifest lists"));
        }
        Ok(Update { manifest, key: signature.key, container })
    }

    /// Streams one file to `sink`. Its bytes reach the sink before the last is checked: what was written
    /// must not be started unless this returns Ok for every file.
    pub fn read(&self, file: &File, sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        self.container.blob(&file.sha256, file.size, sink)
    }

    /// Reads every file, keeping nothing.
    pub fn check(&self) -> Result<()> {
        self.manifest.files.iter().try_for_each(|f| self.read(f, |_| Ok(())))
    }
}

/// Writes an update to `out`, a new file, signed by `key`: `files` are names and the files they hold. It is
/// read back whole before it is kept. The same files and key give the same bytes.
pub fn write(out: &Path, release: &str, device: &str, files: &[(String, PathBuf)], key: &Key) -> Result<Manifest> {
    if out.exists() {
        return Err(refused(format!("{} already exists", out.display())));
    }
    let mut manifest = Manifest { release: release.to_owned(), device: device.to_owned(), files: Vec::new() };
    let mut blobs = BTreeMap::new(); // each content once
    for (name, path) in files {
        let sha256 = sha256_file(path)?;
        let size = fs::metadata(path).map_err(|e| Error::io(e, path))?.len();
        blobs.insert(sha256.clone(), (size, path));
        manifest.files.push(File { name: name.clone(), sha256, size });
    }
    let text = manifest.json();
    Manifest::parse(text.as_bytes())?;
    let partial = out.with_file_name(format!(".{}.partial", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let _ = fs::remove_file(&partial);
    let io = |e| Error::io(e, &partial);
    let result = (|| {
        let mut z = Writer::create(&partial)?;
        z.add("library.json", text.len() as u64, &mut text.as_bytes()).map_err(io)?;
        let sig = signature_over(key, &update_message(text.as_bytes()));
        z.add("library.sig", sig.len() as u64, &mut sig.as_bytes()).map_err(io)?;
        for (hash, (size, path)) in &blobs {
            let mut f = fs::File::open(path).map_err(|e| Error::io(e, path))?;
            z.add(&format!("blobs/{}/{hash}", hash.get(..2).unwrap_or_default()), *size, &mut f).map_err(|e| Error::io(e, path))?;
        }
        z.finish().map_err(io)?;
        Update::open(&partial, device, &[key.public_key()])?.check()?;
        fs::rename(&partial, out).map_err(|e| Error::io(e, out))
    })();
    let _ = fs::remove_file(&partial);
    result.map(|()| manifest)
}

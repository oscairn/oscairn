// SPDX-License-Identifier: AGPL-3.0-or-later
//! The container (RFC 0050, "The container"): `library.json`, the optional `library.sig`, and
//! `blobs/<ab>/<sha256>`, each listing, pack, file blob and chunk named by its hash. A `.olib` is
//! a zip of that tree, read in place; a folder is the same tree unpacked. Blobs may also come from
//! blob stores, folders of `<sha256>` files (a repository's, for a submission that leaves out what
//! it already holds). Every blob is checked against its size and hash as it is read.
use crate::manifest::{MAX_MANIFEST, MAX_SIGNATURE};
use crate::zip::{Zip, BUFFER};
use crate::{is_sha256, refused, Error, Result};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The most entries a container's zip may hold, as the version 3 reader's.
pub const MAX_ENTRIES: u64 = 1 << 20;

enum Holder {
    Zip(Zip, HashMap<String, usize>),
    Folder(PathBuf),
}

pub struct Container {
    holder: Holder,
    stores: Vec<PathBuf>,
    trees: Vec<PathBuf>,
    manifest: Vec<u8>,
    signature: Option<Vec<u8>>,
}

/// A regular file of at most `most` bytes, whole; None when there is none. Links are refused.
fn small_file(path: &Path, most: u64, what: &str, limit: &str) -> Result<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(e, path)),
    };
    if !meta.is_file() {
        return Err(refused(format!("{what} is not a file")));
    }
    if meta.len() > most {
        return Err(refused(format!("{what} is over {limit}")));
    }
    let mut bytes = Vec::new();
    fs::File::open(path).and_then(|f| f.take(most + 1).read_to_end(&mut bytes)).map_err(|e| Error::io(e, path))?;
    if bytes.len() as u64 > most {
        return Err(refused(format!("{what} is over {limit}")));
    }
    Ok(Some(bytes))
}

impl Container {
    /// Opens a `.olib` (a zip) or a package folder, reading its manifest and signature.
    pub fn open(path: &Path) -> Result<Container> {
        if fs::symlink_metadata(path).map_err(|e| Error::io(e, path))?.is_dir() {
            let manifest = small_file(&path.join("library.json"), MAX_MANIFEST, "the manifest", "16 MiB")?.ok_or_else(|| refused("it has no library.json"))?;
            let signature = small_file(&path.join("library.sig"), MAX_SIGNATURE, "its signature", "4 KiB")?;
            return Ok(Container { holder: Holder::Folder(path.to_owned()), stores: Vec::new(), trees: Vec::new(), manifest, signature });
        }
        let zip = Zip::open(path, MAX_ENTRIES)?;
        let mut blobs = HashMap::new();
        let (mut manifest, mut signature) = (None, None);
        for (n, e) in zip.entries.iter().enumerate() {
            if e.directory || e.link {
                return Err(refused(format!("a folder or link in the container: {}", e.name)));
            }
            let blob = e.name.strip_prefix("blobs/").and_then(|rest| rest.split_once('/')).filter(|(ab, hash)| is_sha256(hash) && hash.get(..2) == Some(*ab));
            let fresh = match (e.name.as_str(), blob) {
                ("library.json", _) if e.size > MAX_MANIFEST => return Err(refused("the manifest is over 16 MiB")),
                ("library.json", _) => manifest.replace(n).is_none(),
                ("library.sig", _) if e.size > MAX_SIGNATURE => return Err(refused("its signature is over 4 KiB")),
                ("library.sig", _) => signature.replace(n).is_none(),
                (_, Some((_, hash))) => blobs.insert(hash.to_owned(), n).is_none(),
                _ => return Err(refused(format!("an entry that is not library.json, library.sig or blobs/<ab>/<sha256>: {}", e.name))),
            };
            if !fresh {
                return Err(refused(format!("an entry twice: {}", e.name)));
            }
        }
        let whole = |n: Option<usize>| -> Result<Option<Vec<u8>>> {
            let Some(e) = n.and_then(|n| zip.entries.get(n)) else { return Ok(None) };
            let mut out = Vec::new();
            zip.read(e, |d| {
                out.extend_from_slice(d);
                Ok(())
            })?;
            Ok(Some(out))
        };
        let manifest = whole(manifest)?.ok_or_else(|| refused("it has no library.json"))?;
        let signature = whole(signature)?;
        Ok(Container { holder: Holder::Zip(zip, blobs), stores: Vec::new(), trees: Vec::new(), manifest, signature })
    }

    /// Blobs not in the container are looked for in `store`, a folder of `<sha256>` files.
    pub fn with_store(mut self, store: PathBuf) -> Container {
        self.stores.push(store);
        self
    }

    /// Blobs not in the container are looked for in `tree` too, a folder holding `blobs/<ab>/<sha256>`
    /// (a folder repository's, or a drive's copy of one).
    pub fn with_tree(mut self, tree: PathBuf) -> Container {
        self.trees.push(tree);
        self
    }

    pub fn manifest(&self) -> &[u8] {
        &self.manifest
    }

    pub fn signature(&self) -> Option<&[u8]> {
        self.signature.as_deref()
    }

    fn file(&self, sha256: &str) -> Option<PathBuf> {
        let in_tree = |root: &PathBuf| root.join("blobs").join(sha256.get(..2).unwrap_or_default()).join(sha256);
        let mut places: Vec<PathBuf> = Vec::new();
        if let Holder::Folder(root) = &self.holder {
            places.push(in_tree(root));
        }
        places.extend(self.trees.iter().map(in_tree));
        places.extend(self.stores.iter().map(|s| s.join(sha256)));
        places.into_iter().find(|p| fs::symlink_metadata(p).is_ok())
    }

    /// Whether the blob is there to read (whole and matching or not: reading checks).
    pub fn has(&self, sha256: &str) -> bool {
        match &self.holder {
            Holder::Zip(_, blobs) if blobs.contains_key(sha256) => true,
            _ => is_sha256(sha256) && self.file(sha256).is_some(),
        }
    }

    /// Streams a blob to `sink` and checks it is exactly `size` bytes with this SHA-256. Its bytes
    /// reach the sink before the check, so the caller keeps nothing of a blob this refuses.
    pub fn blob(&self, sha256: &str, size: u64, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut hash = Sha256::new();
        let mut got = 0u64;
        let mut take = |d: &[u8]| -> Result<()> {
            got += d.len() as u64;
            if got > size {
                return Err(refused(format!("a blob larger than its listed size: {sha256}")));
            }
            hash.update(d);
            sink(d)
        };
        match (&self.holder, is_sha256(sha256)) {
            (_, false) => return Err(refused(format!("a blob name that is not a SHA-256: {sha256}"))),
            (Holder::Zip(zip, blobs), _) if blobs.contains_key(sha256) => {
                let e = blobs.get(sha256).and_then(|&n| zip.entries.get(n)).ok_or_else(|| refused(format!("a blob it does not have: {sha256}")))?;
                if e.size != size {
                    return Err(refused(format!("a blob that is not its listed size: {sha256}")));
                }
                zip.read(e, take)?;
            }
            _ => {
                let path = self.file(sha256).ok_or_else(|| refused(format!("a blob it does not have: {sha256}")))?;
                if !fs::symlink_metadata(&path).map_err(|e| Error::io(e, &path))?.is_file() {
                    return Err(refused(format!("a blob that is not a file: {sha256}")));
                }
                // Read as it is now, never past its listed size: a drive can change underneath.
                let mut f = fs::File::open(&path).map_err(|e| Error::io(e, &path))?.take(size + 1);
                let mut buf = vec![0u8; BUFFER];
                loop {
                    let n = f.read(&mut buf).map_err(|e| Error::io(e, &path))?;
                    if n == 0 {
                        break;
                    }
                    take(buf.get(..n).unwrap_or_default())?;
                }
            }
        }
        if got != size || crate::hex(&hash.finalize()) != sha256 {
            return Err(refused(format!("a blob that is not what its listing says: {sha256}")));
        }
        Ok(())
    }

    /// Every blob a `.olib` holds, by SHA-256 and size (none for a folder: its blobs are files).
    pub fn zip_blobs(&self) -> Vec<(String, u64)> {
        match &self.holder {
            Holder::Zip(zip, blobs) => blobs.iter().filter_map(|(h, &n)| zip.entries.get(n).map(|e| (h.clone(), e.size))).collect(),
            Holder::Folder(_) => Vec::new(),
        }
    }

    /// A small blob whole (a listing), checked.
    pub fn blob_bytes(&self, sha256: &str, size: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.blob(sha256, size, |d| {
            out.extend_from_slice(d);
            Ok(())
        })?;
        Ok(out)
    }
}

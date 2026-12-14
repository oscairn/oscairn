// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading a package (RFC 0050, "Signing and verification"): the manifest and its signature,
//! then each part's listing, then every blob, each checked against what names it before anything
//! is kept, and the parts staged into a folder, one folder per part named by its listing's hash.
//! Refused at the first break, and the folder removed.
use crate::container::Container;
use crate::listing::{Listing, Travel, CHUNK, MAX_PACK_ENTRIES};
use crate::manifest::{read_signature, Kind, Manifest, Part, Plugin};
use crate::signing::{key_id, Signature};
use crate::zip::Zip;
use crate::{refused, Error, Result};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_CHUNKS: u64 = 262_144;
/// Files in one package, all its parts together: empty files take no bytes but do take memory and inodes.
pub const MAX_PACKAGE_FILES: usize = 262_144;
pub(crate) const TOO_MANY_FILES: &str = "it has more than 262,144 files";
/// The free room a package's files need beyond their bytes: a block for each, and a margin the system keeps.
const ROOM_PER_FILE: u64 = 4096;
const ROOM_MARGIN: u64 = 64 << 20;
/// How often one chunk blob may stand in a package's files: more is an expansion, not a real file.
pub const MAX_CHUNK_USES: usize = 64;

/// Which parts must be there: the build parts of one platform and the optional parts chosen.
/// Every other part may be absent (an archive made for one device, a drive prepared for one, an
/// export without examples); when its listing is there, it is read and checked whole all the same.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// The platform whose build parts must be there; None for none.
    pub platform: Option<String>,
    /// The IDs of the optional library parts that must be there.
    pub optional: Vec<String>,
    /// Parts not needed, by listing SHA-256: those the device has already (RFC 0050, "Download behavior").
    pub skip: Vec<String>,
    /// The most bytes the parts read may take installed, staging included; None for the format's own limit.
    pub limit: Option<u64>,
    /// The bytes free where they are staged; None when not known.
    pub room: Option<u64>,
}

#[derive(Debug)]
pub enum PartState {
    /// Not in the container, and not needed.
    Absent,
    /// Read, checked and staged at `root`.
    Read { listing: Listing, root: PathBuf },
}

#[derive(Debug)]
pub struct Package {
    pub manifest: Manifest,
    /// The manifest's SHA-256: the package's identity (RFC 0006).
    pub manifest_sha256: String,
    /// library.sig, the publisher's signature over the manifest.
    pub signature: Option<Signature>,
    /// Each part's state, in the manifest's order.
    pub parts: Vec<PartState>,
}

impl Package {
    /// Whether the plugin's claim (RFC 0043) can be kept: library.sig's key also signed one of its
    /// builds in this manifest, any platform's. The installer also needs one of its builds in the store.
    pub fn claim_signed(&self, plugin: &Plugin) -> bool {
        let Some(sig) = &self.signature else { return false };
        self.manifest.parts.iter().flat_map(|p| &p.builds).any(|b| self.manifest.plugin(b) == Some(plugin) && b.signatures.iter().any(|s| s.key == sig.key))
    }

    /// The key ID that signed the manifest, or "unsigned".
    pub fn signer(&self) -> String {
        self.signature.as_ref().map_or_else(|| "unsigned".to_owned(), |s| key_id(&s.key))
    }
}

/// Reads the manifest and its signature alone: every manifest rule, no listing or blob.
pub fn read_manifest(c: &Container) -> Result<(Manifest, Option<Signature>)> {
    let manifest = Manifest::parse(c.manifest())?;
    let signature = c.signature().map(|s| read_signature(s, c.manifest())).transpose()?;
    Ok((manifest, signature))
}

/// Reads and checks the package and stages its parts into `into`, which must not exist yet.
pub fn read(c: &Container, into: &Path, selection: &Selection) -> Result<Package> {
    fs::create_dir(into).map_err(|e| Error::io(e, into))?;
    let result = read_into(c, into, selection);
    if result.is_err() {
        let _ = fs::remove_dir_all(into);
    }
    result
}

fn needed(part: &Part, s: &Selection) -> bool {
    if s.skip.contains(&part.listing) {
        return false;
    }
    match part.kind {
        Kind::Build => s.platform.as_deref() == Some(part.platform.as_str()),
        Kind::Library if part.optional => s.optional.contains(&part.id),
        _ => true,
    }
}

fn read_into(c: &Container, into: &Path, selection: &Selection) -> Result<Package> {
    let (manifest, signature) = read_manifest(c)?;
    if let Some(id) = selection.optional.iter().find(|id| !manifest.parts.iter().any(|p| p.optional && &p.id == *id)) {
        return Err(refused(format!("no optional part {id}")));
    }
    let mut chunks = 0u64;
    let (mut files, mut installed, mut largest) = (0usize, 0u64, 0u64);
    let mut uses: HashMap<String, usize> = HashMap::new();
    let mut parts = Vec::new();
    // Every listing first, small, so that a malformed or oversized part is refused before any blob is fetched.
    let mut listings = Vec::new();
    for part in &manifest.parts {
        if !needed(part, selection) && (!c.has(&part.listing) || selection.skip.contains(&part.listing)) {
            listings.push(None);
            continue;
        }
        if !c.has(&part.listing) {
            return Err(match part.kind {
                Kind::Build => refused(format!(
                    "it has no {} build part ({}) though its manifest lists one: it may be the archive made for another device",
                    part.platform,
                    part.builds.first().map(|b| b.path.as_str()).unwrap_or_default()
                )),
                _ => refused(format!("it does not have the {} part {}", part.kind.name(), describe(part))),
            });
        }
        let listing = Listing::parse_within(&c.blob_bytes(&part.listing, part.listing_size)?, MAX_PACKAGE_FILES - files)?;
        check_part(part, &listing)?;
        chunks += listing.chunks();
        if chunks > MAX_CHUNKS {
            return Err(refused("it has more than 262,144 chunks"));
        }
        files += listing.files.len(); // at most MAX_PACKAGE_FILES: parse_within refused more
        for f in &listing.files {
            if let Travel::Chunks(c) = &f.travel {
                for chunk in c {
                    let n = uses.entry(chunk.clone()).or_default();
                    *n += 1;
                    if *n > MAX_CHUNK_USES {
                        return Err(refused(format!("a chunk stands in more than 64 places: {}", f.path)));
                    }
                }
            }
        }
        installed = installed.saturating_add(listing.installed());
        largest = listing.packs.iter().map(|p| p.size).fold(largest, u64::max);
        listings.push(Some(listing));
    }
    // Before anything is staged: what it takes, each pack's scratch copy included, against the limit and the room.
    let need = installed.saturating_add(largest);
    if let Some(limit) = selection.limit.filter(|l| need > *l) {
        return Err(refused(format!("it takes {} MiB installed, more than this device's limit of {} MiB", need >> 20, limit >> 20)));
    }
    // The room with a margin: each file rounds up to a block, and the system keeps some room to work in.
    let need_room = need.saturating_add(files as u64 * ROOM_PER_FILE).saturating_add(ROOM_MARGIN);
    if let Some(room) = selection.room.filter(|r| need_room > *r) {
        return Err(refused(format!("there is not room for it on this device: it needs {} MiB, {} MiB are free", need_room.div_ceil(1 << 20), room >> 20)));
    }
    for (part, listing) in manifest.parts.iter().zip(listings) {
        let Some(listing) = listing else {
            parts.push(PartState::Absent);
            continue;
        };
        let root = into.join(&part.listing);
        fs::create_dir(&root).map_err(|e| Error::io(e, &root))?;
        stage(c, &listing, &root, into)?;
        parts.push(PartState::Read { listing, root });
    }
    let manifest_sha256 = crate::sha256(c.manifest());
    Ok(Package { manifest, manifest_sha256, signature, parts })
}

/// What a download must still fetch before `read` can stage the selection (RFC 0050, "Download
/// behavior"), each blob by SHA-256 and size: the needed listings the container lacks; once it has
/// them all, the packs, file blobs and chunks they name that it lacks. Each listing is checked
/// against its part as `read` checks it, so a malformed one is refused before its blobs are fetched.
pub fn missing(c: &Container, selection: &Selection) -> Result<Vec<(String, u64)>> {
    let (manifest, _) = read_manifest(c)?;
    let wanted: Vec<&Part> = manifest.parts.iter().filter(|p| needed(p, selection)).collect();
    let listings: Vec<(String, u64)> = wanted.iter().filter(|p| !c.has(&p.listing)).map(|p| (p.listing.clone(), p.listing_size)).collect();
    if !listings.is_empty() {
        return Ok(listings);
    }
    let mut out: Vec<(String, u64)> = Vec::new();
    let mut want = |sha256: &str, size: u64| {
        if !c.has(sha256) && !out.iter().any(|(s, _)| s == sha256) {
            out.push((sha256.to_owned(), size));
        }
    };
    for part in wanted {
        let listing = Listing::parse_within(&c.blob_bytes(&part.listing, part.listing_size)?, MAX_PACKAGE_FILES)?;
        check_part(part, &listing)?;
        for pack in &listing.packs {
            want(&pack.sha256, pack.size);
        }
        for file in &listing.files {
            match &file.travel {
                Travel::Pack(_) => {}
                Travel::Whole => want(&file.sha256, file.size),
                Travel::Chunks(chunks) => {
                    let mut left = file.size;
                    for chunk in chunks {
                        want(chunk, left.min(CHUNK));
                        left -= left.min(CHUNK);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn describe(part: &Part) -> String {
    if part.id.is_empty() {
        part.listing.clone()
    } else {
        format!("{} {}", part.id, part.version)
    }
}

/// The rules between a part and its listing, before any of its blobs is read.
fn check_part(part: &Part, listing: &Listing) -> Result<()> {
    if listing.installed() != part.installed {
        return Err(refused(format!("the {} part {} does not take the bytes its manifest says", part.kind.name(), describe(part))));
    }
    match part.kind {
        Kind::Build => {
            // One bundle, at the builds' path, whose digest is each build's: locks and build signatures hold as they are.
            let path = part.builds.first().map(|b| b.path.as_str()).unwrap_or_default();
            let digest = listing.bundle_digest(path).ok_or_else(|| refused(format!("a {} build part holds more than its bundle {path}", part.platform)))?;
            if part.builds.iter().any(|b| b.sha256 != digest) {
                return Err(refused(format!("a {} build that is not what the manifest says: {path}", part.platform)));
            }
        }
        Kind::Library => {
            for item in &part.items {
                let prefix = format!("{}/", item.path);
                if !listing.files.iter().any(|f| f.path.starts_with(&prefix)) {
                    return Err(refused(format!("an item is not in its part: {}", item.path)));
                }
            }
        }
        Kind::Assets | Kind::Licenses => {}
    }
    Ok(())
}

/// A new file at `root/path`, its parent folders made.
fn create(root: &Path, path: &str) -> Result<(fs::File, PathBuf)> {
    let out = root.join(path);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::io(e, parent))?;
    }
    let f = fs::File::options().write(true).create_new(true).open(&out).map_err(|e| Error::io(e, &out))?;
    Ok((f, out))
}

fn write_to<'a>(f: &'a mut fs::File, out: &'a Path, hash: &'a mut Sha256) -> impl FnMut(&[u8]) -> Result<()> + 'a {
    move |d| {
        hash.update(d);
        f.write_all(d).map_err(|e| Error::io(e, out))
    }
}

fn stage(c: &Container, listing: &Listing, root: &Path, into: &Path) -> Result<()> {
    // Packs: each blob checked whole into a scratch file, then its entries, which must be exactly
    // the files that name it, each extracted to its listed size and no more, and hashed.
    for (n, pack) in listing.packs.iter().enumerate() {
        let scratch = into.join(format!(".pack-{}", pack.sha256));
        {
            let mut f = fs::File::options().write(true).create_new(true).open(&scratch).map_err(|e| Error::io(e, &scratch))?;
            c.blob(&pack.sha256, pack.size, |d| f.write_all(d).map_err(|e| Error::io(e, &scratch)))?;
        }
        let mut expected: HashMap<&str, &crate::listing::File> =
            listing.files.iter().filter(|f| f.travel == Travel::Pack(n)).map(|f| (f.path.as_str(), f)).collect();
        let zip = Zip::open(&scratch, MAX_PACK_ENTRIES as u64).map_err(|e| refused(format!("a pack that is not a zip ({e}): {}", pack.sha256)))?;
        for e in &zip.entries {
            if e.directory || e.link {
                return Err(refused(format!("a folder or link in a pack: {}", e.name)));
            }
            let file = expected
                .remove(e.name.as_str())
                .ok_or_else(|| refused(format!("a pack holding a file twice or one its listing does not put there: {}", e.name)))?;
            if e.size != file.size {
                return Err(refused(format!("a packed file that is not its listed size: {}", e.name)));
            }
            let (mut f, out) = create(root, &file.path)?;
            let mut hash = Sha256::new();
            zip.read(e, write_to(&mut f, &out, &mut hash))?;
            if crate::hex(&hash.finalize()) != file.sha256 {
                return Err(refused(format!("a packed file that is not what its listing says: {}", e.name)));
            }
        }
        if let Some(missing) = expected.keys().next() {
            return Err(refused(format!("a pack without a file its listing puts there: {missing}")));
        }
        drop(zip);
        fs::remove_file(&scratch).map_err(|e| Error::io(e, &scratch))?;
    }
    for file in &listing.files {
        match &file.travel {
            Travel::Pack(_) => {}
            Travel::Whole => {
                let (mut f, out) = create(root, &file.path)?;
                c.blob(&file.sha256, file.size, |d| f.write_all(d).map_err(|e| Error::io(e, &out)))?;
            }
            Travel::Chunks(chunks) => {
                // Assembled in order, each chunk checked, then the whole file.
                let (mut f, out) = create(root, &file.path)?;
                let mut hash = Sha256::new();
                let mut left = file.size;
                for chunk in chunks {
                    let size = left.min(CHUNK);
                    c.blob(chunk, size, write_to(&mut f, &out, &mut hash))?;
                    left -= size;
                }
                if crate::hex(&hash.finalize()) != file.sha256 {
                    return Err(refused(format!("a chunked file that is not what its listing says: {}", file.path)));
                }
            }
        }
    }
    Ok(())
}

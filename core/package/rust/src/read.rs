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
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_CHUNKS: u64 = 262_144;
/// How a refusal for want of room begins: the package itself is sound, so an installer keeps what it downloaded.
pub const NO_ROOM: &str = "there is not room for it on this device";

/// The free room a package's files need beyond their bytes, as #645's install check has it: a block for each, and
/// 64 MiB the system keeps to work in. `Selection::room` is compared against the bytes plus both.
const ROOM_PER_FILE: u64 = 4096;
const ROOM_MARGIN: u64 = 64 << 20;

/// A part to skip (already held on this device or superseded), matched by its full identity
/// (kind, ID, version, platform, listing SHA-256 and, as a build part has no ID of its own, the
/// plugins it holds) so a listing held under one part never skips a different part reusing the
/// same listing hash, such as an identical build under another plugin ID (#585).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipPart {
    pub kind: Kind,
    pub id: String,
    pub version: String,
    pub platform: String,
    pub listing: String,
    /// A build part's plugins, each (format, ID, version); none for any other part.
    pub builds: Vec<(String, String, String)>,
}

impl SkipPart {
    pub fn matches(&self, part: &Part) -> bool {
        self.kind == part.kind
            && self.id == part.id
            && self.version == part.version
            && self.platform == part.platform
            && self.listing == part.listing
            && part.holds_builds(&self.builds)
    }
}

/// Which parts must be there: the build and app parts of one platform and the optional parts chosen.
/// Every other part may be absent (an archive made for one device, a drive prepared for one, an
/// export without examples); when its listing is there, it is read and checked whole all the same.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// The platform whose build and app parts must be there; None for none.
    pub platform: Option<String>,
    /// The IDs of the optional library parts that must be there.
    pub optional: Vec<String>,
    /// Parts not needed, by full part identity: those the device has already (RFC 0050, "Download behavior").
    pub skip: Vec<SkipPart>,
    /// The bytes free where they are staged; None: read from the file system (not checked where that cannot be read).
    /// Refused before anything is staged when the parts take more than this, their files' blocks and the margin included.
    pub room: Option<u64>,
    /// No build part is read, staged or fetched, present or not: where no plugin binary may load (iOS, #965), a build
    /// would only take space.
    pub no_builds: bool,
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

pub(crate) fn room(into: &Path, s: &Selection) -> Option<u64> {
    s.room.or_else(|| crate::space::available(into))
}

fn skipped(part: &Part, s: &Selection) -> bool {
    (s.no_builds && matches!(part.kind, Kind::Build | Kind::App)) || s.skip.iter().any(|x| x.matches(part))
}

fn needed(part: &Part, s: &Selection) -> bool {
    if skipped(part, s) {
        return false;
    }
    match part.kind {
        Kind::Build | Kind::App => s.platform.as_deref() == Some(part.platform.as_str()),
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
    let mut parts = Vec::new();
    // Every listing first, small, so that a malformed or oversized part is refused before any blob is fetched.
    let mut listings = Vec::new();
    for part in &manifest.parts {
        if !needed(part, selection) && (!c.has(&part.listing) || skipped(part, selection)) {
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
                Kind::App => refused(format!(
                    "it has no {} part of the app {} though its manifest lists one: it may be the archive made for another device",
                    part.platform, part.id
                )),
                _ => refused(format!("it does not have the {} part {}", part.kind.name(), describe(part))),
            });
        }
        let listing = Listing::parse(&c.blob_bytes(&part.listing, part.listing_size)?)?;
        check_part(part, &listing, &manifest.plugins)?;
        chunks += listing.chunks();
        if chunks > MAX_CHUNKS {
            return Err(refused("it has more than 262,144 chunks"));
        }
        files += listing.files.len();
        installed = installed.saturating_add(listing.installed());
        largest = listing.packs.iter().map(|p| p.size).fold(largest, u64::max);
        listings.push(Some(listing));
    }
    // Before anything is staged: what it takes, each pack's scratch copy included, against the room free. Room for
    // its bytes alone is not enough: each file rounds up to a block, and the system keeps some room to work in.
    let need = installed.saturating_add(largest);
    let need_room = need.saturating_add((files as u64).saturating_mul(ROOM_PER_FILE)).saturating_add(ROOM_MARGIN);
    if let Some(room) = room(into, selection).filter(|r| need_room > *r) {
        return Err(refused(format!("{NO_ROOM}: it needs {} MiB, {} MiB are free", need_room.div_ceil(1 << 20), room >> 20)));
    }
    for (i, (part, listing)) in manifest.parts.iter().zip(listings).enumerate() {
        let Some(listing) = listing else {
            parts.push(PartState::Absent);
            continue;
        };
        // Short name: a 64-hex listing hash here exceeded Windows MAX_PATH (#837).
        let root = into.join(format!("p{i}"));
        fs::create_dir(&root).map_err(|e| Error::io(e, &root))?;
        stage(c, &listing, &root, into)?;
        if part.kind == Kind::App {
            check_app_manifest(part, &root)?;
        }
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
    let mut wanted_blobs = HashSet::new();
    let mut want = |sha256: &str, size: u64| {
        if wanted_blobs.insert(sha256.to_owned()) && !c.has(sha256) {
            out.push((sha256.to_owned(), size));
        }
    };
    for part in wanted {
        let listing = Listing::parse(&c.blob_bytes(&part.listing, part.listing_size)?)?;
        check_part(part, &listing, &manifest.plugins)?;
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
fn check_part(part: &Part, listing: &Listing, plugins: &[crate::manifest::Plugin]) -> Result<()> {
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
            // Each UI module its plugins declare for this platform (RFC 0048) is in the part.
            for p in plugins.iter().filter(|p| part.builds.iter().any(|b| b.id == p.id)) {
                if let Some(module) = p.ui.as_ref().and_then(|u| u.module(&part.platform).and_then(|i| u.modules.get(i))) {
                    let at = module.path.replace("{platform}", &part.platform);
                    if !listing.files.iter().any(|f| f.path == at) {
                        return Err(refused(format!("the {} build part has no UI module {at} for {}", part.platform, p.id)));
                    }
                }
            }
        }
        Kind::Library => {
            let mut paths: Vec<&str> = listing.files.iter().map(|f| f.path.as_str()).collect();
            paths.sort_unstable();
            for item in &part.items {
                let prefix = format!("{}/", item.path);
                let first = paths.partition_point(|p| *p < prefix.as_str()); // any path under it comes right here
                if !paths.get(first).is_some_and(|p| p.starts_with(&prefix)) {
                    return Err(refused(format!("an item is not in its part: {}", item.path)));
                }
            }
        }
        Kind::App => {
            // The app's folder, its manifest at the root, whose digest is what the app's signatures are over.
            if !listing.files.iter().any(|f| f.path == "app.json") {
                return Err(refused(format!("a {} part of the app {} has no app.json at its root", part.platform, part.id)));
            }
            if listing.tree_digest() != part.sha256 {
                return Err(refused(format!("a {} part of the app {} that is not what the manifest says", part.platform, part.id)));
            }
        }
        Kind::Assets | Kind::Licenses => {}
    }
    Ok(())
}

/// An app part's `app.json` names the ID and version the part is signed under: the shell runs an app under its
/// app.json's ID (its data folder, the musician's choices), so a part signed as one app that says it is another is refused.
fn check_app_manifest(part: &Part, root: &Path) -> Result<()> {
    let file = root.join("app.json");
    let small = fs::metadata(&file).map_err(|e| Error::io(e, &file))?.len() <= 256 * 1024;
    let doc = if small { crate::json::parse(&fs::read(&file).map_err(|e| Error::io(e, &file))?, 64).ok() } else { None };
    let field = |key: &str| doc.as_ref().and_then(|d| d.get(key)).and_then(crate::json::Value::as_str);
    if field("id") != Some(part.id.as_str()) || field("appVersion") != Some(part.version.as_str()) {
        return Err(refused(format!("the app {} {}'s app.json does not name that ID and version", part.id, part.version)));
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
    let mut packed: Vec<HashMap<&str, &crate::listing::File>> = vec![HashMap::new(); listing.packs.len()];
    for file in &listing.files {
        if let Travel::Pack(n) = file.travel {
            if let Some(files) = packed.get_mut(n) {
                files.insert(&file.path, file);
            }
        }
    }
    for (pack, mut expected) in listing.packs.iter().zip(packed) {
        let scratch = into.join(format!(".pack-{}", pack.sha256));
        {
            let mut f = fs::File::options().write(true).create_new(true).open(&scratch).map_err(|e| Error::io(e, &scratch))?;
            c.blob(&pack.sha256, pack.size, |d| f.write_all(d).map_err(|e| Error::io(e, &scratch)))?;
        }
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

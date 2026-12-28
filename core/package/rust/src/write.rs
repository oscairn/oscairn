// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writing a package (RFC 0050): each part's files from a folder into a listing, packs, whole
//! blobs and chunks by the packing rule, the manifest naming every listing by hash, the optional
//! signature, and the container. The same files give the same bytes: packs are stored zips in
//! path order, blobs are named by hash, and the container holds them in hash order.
use crate::listing::{Travel, CHUNK, MAX_PACK, MAX_PACK_ENTRIES};
use crate::manifest::{Kind, Manifest, Part};
use crate::rules::safe_path;
use crate::signing::{Key, Signature};
use crate::zip::{Writer, BUFFER};
use crate::{refused, Error, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Files under this size go in packs; from it up to CHUNK each is one blob.
pub const MIN_BLOB: u64 = 1 << 20;

fn io(path: &Path) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::io(e, path)
}

/// Each regular file under `root`, by its path there, in path order; hidden files left out, as
/// bundleDigest and archives leave them out. A link is refused.
pub fn files(root: &Path) -> Result<Vec<String>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(io(dir))? {
            let entry = entry.map_err(io(dir))?;
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = entry.file_type().map_err(io(&path))?;
            if kind.is_symlink() {
                return Err(refused(format!("a link in what is being packed: {}", path.display())));
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let name = relative.to_str().ok_or_else(|| refused(format!("a file name that is not UTF-8: {}", path.display())))?;
                out.push(name.replace('\\', "/"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if fs::symlink_metadata(root).map_err(io(root))?.is_file() {
        return Ok(out);
    }
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.split('/').cmp(b.split('/')));
    Ok(out)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path).map_err(io(path))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; BUFFER];
    loop {
        match f.read(&mut buf).map_err(io(path))? {
            0 => return Ok(crate::hex(&hash.finalize())),
            n => hash.update(buf.get(..n).unwrap_or_default()),
        }
    }
}

/// A plugin build's digest, as core/control's bundleDigest: a file's SHA-256, or for a bundle (a
/// folder) the SHA-256 of each file's path and SHA-256, one per line, in path order.
pub fn bundle_digest(build: &Path) -> Result<String> {
    if fs::symlink_metadata(build).map_err(io(build))?.is_file() {
        return sha256_file(build);
    }
    let mut lines = String::new();
    for f in files(build)? {
        lines += &format!("{f}\n{}\n", sha256_file(&build.join(&f))?);
    }
    Ok(crate::sha256(lines.as_bytes()))
}

/// JSON text, written in the order given.
pub enum Json {
    Str(String),
    Num(u64),
    Float(f64),
    Bool(bool),
    Arr(Vec<Json>),
    Obj(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn text(&self) -> String {
        let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
        match self {
            Json::Str(s) => quote(s),
            Json::Num(n) => n.to_string(),
            Json::Float(x) => serde_json::to_string(x).unwrap_or_default(),
            Json::Bool(b) => b.to_string(),
            Json::Arr(items) => format!("[{}]", items.iter().map(Json::text).collect::<Vec<_>>().join(",")),
            Json::Obj(members) => format!("{{{}}}", members.iter().map(|(k, v)| format!("{}:{}", quote(k), v.text())).collect::<Vec<_>>().join(",")),
        }
    }
}

fn s(text: &str) -> Json {
    Json::Str(text.to_owned())
}

fn signatures(list: &[Signature]) -> Json {
    Json::Arr(list.iter().map(|x| Json::Obj(vec![("key", s(&x.key)), ("signature", s(&x.signature))])).collect())
}

/// The manifest's bytes, as written: fields in the RFC's order, one line.
pub fn manifest_json(m: &Manifest) -> String {
    let mut top = vec![("format", s("oscairn.package")), ("version", Json::Num(4)), ("id", s(&m.id)), ("name", s(&m.name)), ("release", s(&m.release))];
    if !m.license.is_empty() {
        top.push(("license", s(&m.license)));
    }
    if !m.source_url.is_empty() {
        top.push(("source", Json::Obj(vec![("url", s(&m.source_url)), ("revision", s(&m.source_revision))])));
    }
    if let Some(r) = &m.requires_oscairn {
        let mut o = vec![("min", s(&r.min))];
        if !r.max.is_empty() {
            o.push(("max", s(&r.max)));
        }
        top.push(("requiresOscairn", Json::Obj(o)));
    }
    if !m.dependencies.is_empty() {
        let list = m.dependencies.iter().map(|d| {
            let mut o = vec![("id", s(&d.id)), ("version", s(&d.version))];
            if !d.max_version.is_empty() {
                o.push(("maxVersion", s(&d.max_version)));
            }
            if !d.repository.is_empty() {
                o.push(("repository", s(&d.repository)));
            }
            Json::Obj(o)
        });
        top.push(("dependencies", Json::Obj(vec![("packages", Json::Arr(list.collect()))])));
    }
    if let Some(mf) = &m.models_for {
        let mut o = vec![("id", s(&mf.id))];
        if !mf.version.is_empty() {
            o.push(("version", s(&mf.version)));
        }
        top.push(("modelsFor", Json::Obj(o)));
    }
    let plugins = m.plugins.iter().map(|p| {
        let mut o = vec![("format", s(&p.format)), ("id", s(&p.id)), ("version", s(&p.version)), ("name", s(&p.name))];
        if !p.opens_state_from.is_empty() {
            o.push(("opensStateFrom", s(&p.opens_state_from)));
        }
        if !p.sound_changes.is_empty() {
            o.push(("soundChanges", s(&p.sound_changes)));
        }
        if !p.assets.is_empty() {
            o.push(("assets", Json::Arr(p.assets.iter().map(|a| Json::Obj(vec![("id", s(&a.id)), ("version", s(&a.version))])).collect())));
        }
        if let Some(ui) = &p.ui {
            o.push(("ui", ui_json(ui)));
        }
        Json::Obj(o)
    });
    top.push(("plugins", Json::Arr(plugins.collect())));
    top.push(("parts", Json::Arr(m.parts.iter().map(part_json).collect())));
    Json::Obj(top).text() + "\n"
}

pub(crate) fn ui_json(ui: &crate::ui::Ui) -> Json {
    let size = |(w, h): (u32, u32)| Json::Arr(vec![Json::Num(w.into()), Json::Num(h.into())]);
    let modules = ui.modules.iter().map(|m| {
        let mut o = vec![("platforms", Json::Arr(m.platforms.iter().map(|p| s(p)).collect())), ("path", s(&m.path))];
        if m.memory > 0 {
            o.push(("memory", Json::Num(m.memory)));
        }
        Json::Obj(o)
    });
    let modes = ui.modes.iter().map(|m| {
        Json::Obj(vec![
            ("id", s(&m.id)),
            ("min", size(m.min)),
            ("preferred", size(m.preferred)),
            ("responsive", Json::Bool(m.responsive)),
            ("focusMap", Json::Bool(m.focus_map)),
        ])
    });
    let mut o = vec![
        ("modules", Json::Arr(modules.collect())),
        ("modes", Json::Arr(modes.collect())),
        ("prefer", s(if ui.prefer_custom { "custom" } else { "generated" })),
    ];
    if let Some(e) = ui.elements {
        o.push(("elements", s(e.name())));
    }
    if !ui.inputs.is_empty() {
        o.push(("inputs", Json::Arr(ui.inputs.iter().map(|i| s(i)).collect())));
    }
    Json::Obj(o)
}

fn part_json(p: &Part) -> Json {
    let mut o = vec![("kind", s(p.kind.name())), ("role", s(if p.optional { "optional" } else { "required" }))];
    if matches!(p.kind, Kind::Build | Kind::App) {
        o.push(("platform", s(&p.platform)));
    }
    if matches!(p.kind, Kind::Assets | Kind::Library | Kind::App) {
        o.extend([("id", s(&p.id)), ("version", s(&p.version)), ("name", s(&p.name))]);
    }
    if p.kind == Kind::App {
        o.extend([("sha256", s(&p.sha256)), ("signatures", signatures(&p.signatures))]);
    }
    if !p.license.is_empty() {
        o.push(("license", s(&p.license)));
    }
    if !p.source_url.is_empty() {
        o.push(("source", Json::Obj(vec![("url", s(&p.source_url)), ("revision", s(&p.source_revision))])));
    }
    o.push(("listing", Json::Obj(vec![("sha256", s(&p.listing)), ("size", Json::Num(p.listing_size))])));
    o.push(("installed", Json::Num(p.installed)));
    if p.kind == Kind::Build {
        let builds = p.builds.iter().map(|b| {
            let mut o = vec![
                ("format", s(&b.format)),
                ("id", s(&b.id)),
                ("version", s(&b.version)),
                ("path", s(&b.path)),
                ("sha256", s(&b.sha256)),
                ("signatures", signatures(&b.signatures)),
            ];
            if b.cpu > 0.0 || b.memory > 0 {
                o.push(("estimate", Json::Obj(vec![("cpu", Json::Float(b.cpu)), ("memory", Json::Num(b.memory))])));
            }
            Json::Obj(o)
        });
        o.push(("builds", Json::Arr(builds.collect())));
    }
    if p.kind == Kind::Library {
        let items = p.items.iter().map(|i| {
            Json::Obj(vec![("kind", s(&i.kind)), ("id", s(&i.id)), ("name", s(&i.name)), ("path", s(&i.path)), ("signatures", signatures(&i.signatures))])
        });
        o.push(("items", Json::Arr(items.collect())));
    }
    Json::Obj(o)
}

/// Blobs being written, each once, in a folder by hash.
struct Blobs {
    dir: PathBuf,
    scratch: PathBuf,
}

impl Blobs {
    /// Moves the scratch file in under its hash, or drops it when that blob is there already.
    fn keep(&self) -> Result<(String, u64)> {
        let hash = sha256_file(&self.scratch)?;
        let size = fs::metadata(&self.scratch).map_err(io(&self.scratch))?.len();
        let to = self.dir.join(&hash);
        if to.exists() {
            fs::remove_file(&self.scratch).map_err(io(&self.scratch))?;
        } else {
            fs::rename(&self.scratch, &to).map_err(io(&to))?;
        }
        Ok((hash, size))
    }
    fn create(&self) -> Result<fs::File> {
        fs::File::create(&self.scratch).map_err(io(&self.scratch))
    }
}

/// The packing rule's group of a small file: its item's folder in a library part, else its top
/// folder (none for a file at the part's root).
fn group(part: &Part, path: &str) -> String {
    if let Some(item) = part.items.iter().find(|i| path.starts_with(&format!("{}/", i.path))) {
        return item.path.clone();
    }
    path.rsplit_once('/').map(|_| path.split('/').next().unwrap_or_default().to_owned()).unwrap_or_default()
}

/// One part's listing and blobs: fills its listing, size and installed bytes, and each build's digest.
fn write_part(part: &mut Part, folder: &Path, blobs: &Blobs) -> Result<()> {
    if !fs::symlink_metadata(folder).map_err(io(folder))?.is_dir() {
        return Err(refused(format!("a part is a folder of its files: {}", folder.display())));
    }
    let names = files(folder)?;
    if names.is_empty() {
        return Err(refused(format!("a part with no files: {}", folder.display())));
    }
    let mut listed: Vec<(String, String, u64, Travel)> = Vec::new();
    let mut small: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
    for name in &names {
        if !safe_path(name) {
            return Err(refused(format!("a file that cannot be packed: {name}")));
        }
        let path = folder.join(name);
        let size = fs::metadata(&path).map_err(io(&path))?.len();
        let sha = sha256_file(&path)?;
        let travel = if size < MIN_BLOB {
            small.entry(group(part, name)).or_default().push((name.clone(), size));
            Travel::Pack(0)
        } else if size <= CHUNK {
            fs::copy(&path, &blobs.scratch).map_err(io(&path))?;
            blobs.keep()?;
            Travel::Whole
        } else {
            let mut f = fs::File::open(&path).map_err(io(&path))?;
            let mut chunks = Vec::new();
            let mut left = size;
            while left > 0 {
                let n = left.min(CHUNK);
                std::io::copy(&mut (&mut f).take(n), &mut blobs.create()?).map_err(io(&path))?;
                chunks.push(blobs.keep()?.0);
                left -= n;
            }
            Travel::Chunks(chunks)
        };
        listed.push((name.clone(), sha, size, travel));
    }
    // Packs: each group's files in path order, a new pack before one would pass 64 MiB or 65,536 files.
    let mut packs: Vec<(String, u64)> = Vec::new();
    let mut pack_of: BTreeMap<String, usize> = BTreeMap::new();
    for files in small.values() {
        let mut batch: Vec<&(String, u64)> = Vec::new();
        let mut bytes = 22u64;
        let mut flush = |batch: &mut Vec<&(String, u64)>| -> Result<()> {
            if batch.is_empty() {
                return Ok(());
            }
            let mut w = Writer::create(&blobs.scratch)?;
            for (name, size) in batch.iter() {
                let path = folder.join(name);
                w.add(name, *size, &mut fs::File::open(&path).map_err(io(&path))?).map_err(io(&path))?;
            }
            w.finish().map_err(io(&blobs.scratch))?;
            let kept = blobs.keep()?;
            for (name, _) in batch.iter() {
                pack_of.insert(name.clone(), packs.len());
            }
            packs.push(kept);
            batch.clear();
            Ok(())
        };
        for file in files {
            let entry = 76 + 2 * file.0.len() as u64 + file.1;
            if bytes + entry > MAX_PACK || batch.len() >= MAX_PACK_ENTRIES {
                flush(&mut batch)?;
                bytes = 22;
            }
            batch.push(file);
            bytes += entry;
        }
        flush(&mut batch)?;
    }
    let files_json = listed.iter().map(|(name, sha, size, travel)| {
        let mut o = vec![("path", s(name)), ("sha256", s(sha)), ("size", Json::Num(*size))];
        match travel {
            Travel::Pack(_) => o.push(("pack", Json::Num(pack_of.get(name).copied().unwrap_or(0) as u64))),
            Travel::Chunks(c) => o.push(("chunks", Json::Arr(c.iter().map(|h| s(h)).collect()))),
            Travel::Whole => {}
        }
        Json::Obj(o)
    });
    let mut listing = vec![("format", s("oscairn.part")), ("version", Json::Num(1)), ("files", Json::Arr(files_json.collect()))];
    if !packs.is_empty() {
        listing.push(("packs", Json::Arr(packs.iter().map(|(h, n)| Json::Obj(vec![("sha256", s(h)), ("size", Json::Num(*n))])).collect())));
    }
    let text = Json::Obj(listing).text() + "\n";
    fs::write(&blobs.scratch, &text).map_err(io(&blobs.scratch))?;
    (part.listing, part.listing_size) = blobs.keep()?;
    part.installed = listed.iter().map(|f| f.2).sum();
    if part.kind == Kind::Build {
        let parsed = crate::listing::Listing::parse(text.as_bytes())?;
        for b in &mut part.builds {
            b.sha256 = parsed.bundle_digest(&b.path).ok_or_else(|| refused(format!("a build part holds more than its bundle {}", b.path)))?;
        }
    }
    if part.kind == Kind::App {
        part.sha256 = crate::listing::Listing::parse(text.as_bytes())?.tree_digest();
    }
    Ok(())
}

/// Writes the package to `out`, a new file: each part of `m` from the folder at the same index of
/// `folders` (its listing, installed bytes and builds' digests filled in), signed by `key` if given.
/// Returns the manifest's bytes. Nothing is left at `out` on failure.
pub fn write(out: &Path, m: &Manifest, folders: &[PathBuf], key: Option<&Key>) -> Result<Vec<u8>> {
    if out.exists() {
        return Err(refused(format!("{} already exists", out.display())));
    }
    if folders.len() != m.parts.len() {
        return Err(refused("a folder for each part"));
    }
    let parent = out.parent().unwrap_or(Path::new("."));
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let work = parent.join(format!(".{name}.blobs"));
    let partial = parent.join(format!(".{name}.partial"));
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_file(&partial);
    let result = (|| {
        fs::create_dir_all(&work).map_err(io(&work))?;
        let blobs = Blobs { scratch: work.join(".scratch"), dir: work.clone() };
        let mut m = m.clone();
        for (part, folder) in m.parts.iter_mut().zip(folders) {
            write_part(part, folder, &blobs)?;
        }
        let manifest = manifest_json(&m).into_bytes();
        Manifest::parse(&manifest)?;
        let mut z = Writer::create(&partial)?;
        z.add("library.json", manifest.len() as u64, &mut manifest.as_slice()).map_err(io(&partial))?;
        if let Some(key) = key {
            let text = signature_json(key, &manifest);
            z.add("library.sig", text.len() as u64, &mut text.as_bytes()).map_err(io(&partial))?;
        }
        let mut hashes: Vec<String> = fs::read_dir(&work)
            .map_err(io(&work))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| crate::is_sha256(n))
            .collect();
        hashes.sort();
        for h in hashes {
            let path = work.join(&h);
            let size = fs::metadata(&path).map_err(io(&path))?.len();
            z.add(&format!("blobs/{}/{h}", h.get(..2).unwrap_or_default()), size, &mut fs::File::open(&path).map_err(io(&path))?).map_err(io(&path))?;
        }
        z.finish().map_err(io(&partial))?;
        if out.exists() {
            return Err(refused(format!("{} already exists", out.display())));
        }
        fs::rename(&partial, out).map_err(io(out))?;
        Ok(manifest)
    })();
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_file(&partial);
    result
}

/// The text of library.sig: `key`'s signature over the manifest's exact bytes.
pub fn signature_json(key: &Key, manifest: &[u8]) -> String {
    signature_over(key, &crate::signing::archive_message(manifest))
}

pub(crate) fn signature_over(key: &Key, message: &[u8]) -> String {
    let sig = key.sign(message);
    Json::Obj(vec![("key", s(&sig.key)), ("signature", s(&sig.signature))]).text() + "\n"
}

/// Signs a `.olib` whole again (RFC 0050, "Signing and verification"): the same manifest and blobs, each checked as it is
/// copied, and library.sig by `key` in place of any there. Written beside it and moved in once complete.
pub fn sign_again(path: &Path, key: &Key) -> Result<()> {
    let c = crate::container::Container::open(path)?;
    crate::manifest::Manifest::parse(c.manifest())?;
    let partial = path.with_file_name(format!(".{}.signing", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let result = (|| {
        let mut z = Writer::create(&partial)?;
        let manifest = c.manifest().to_vec();
        z.add("library.json", manifest.len() as u64, &mut manifest.as_slice()).map_err(io(&partial))?;
        let text = signature_json(key, &manifest);
        z.add("library.sig", text.len() as u64, &mut text.as_bytes()).map_err(io(&partial))?;
        let mut blobs = c.zip_blobs();
        blobs.sort();
        for (h, size) in blobs {
            let mut bytes = Vec::new();
            c.blob(&h, size, |d| {
                bytes.extend_from_slice(d);
                Ok(())
            })?;
            z.add(&format!("blobs/{}/{h}", h.get(..2).unwrap_or_default()), size, &mut bytes.as_slice()).map_err(io(&partial))?;
        }
        z.finish().map_err(io(&partial))?;
        fs::rename(&partial, path).map_err(io(path))
    })();
    let _ = fs::remove_file(&partial);
    result
}

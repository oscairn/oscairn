// SPDX-License-Identifier: AGPL-3.0-or-later
//! A package repository as a device reads it (RFC 0031), ported from core/control/src/repository.cpp function by
//! function: repository.json, the root, signed by the index key in repository.sig; the index key, signed by the root
//! key; the revocation list and the index, named in the root by their hashes; deltas from a kept index; and blobs,
//! named by theirs. Every byte is untrusted until it verifies, and every refusal says why, in the C++'s words.

use super::signing::{index_message, key_id, signatures, verify, Signature};
use crate::json::{self, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MAX_ROOT: u64 = 1 << 20;
const MAX_SIGNATURES: u64 = 64 << 10;
const MAX_INDEX_GZ: u64 = 64 << 20;
const MAX_INDEX: u64 = 256 << 20;
const MAX_PIECES: u64 = 64 << 20;
const MAX_PIECE_COUNT: usize = 1 << 20;
const MAX_PIECE_BYTES: u64 = 8 << 30; // an archive's limit in all (docs/library-archive.md)

fn bad(why: &str) -> String {
    format!("not a usable repository: {why}")
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(file: &Path) -> String {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(file) else { return String::new() };
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash.update(buffer.get(..n).unwrap_or_default()),
            Err(_) => return String::new(),
        }
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn parse(bytes: &[u8], what: &str) -> Result<Value, String> {
    if json::preflight(bytes, 16).is_some() {
        return Err(bad(&format!("{what} is not valid JSON")));
    }
    match json::parse(bytes) {
        Some(v @ Value::Object(_)) => Ok(v),
        _ => Err(bad(&format!("{what} is not a JSON object"))),
    }
}

fn text(v: Option<&Value>, what: &str, optional: bool) -> Result<String, String> {
    match v {
        None | Some(Value::Null) if optional => Ok(String::new()),
        Some(Value::String(s)) if s.len() > 4096 => Err(bad(&format!("`{what}` is too long"))),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(bad(&format!("`{what}` is missing or not text"))),
    }
}
fn required(v: Option<&Value>, what: &str) -> Result<String, String> {
    text(v, what, false)
}

fn number(v: Option<&Value>, what: &str) -> Result<u64, String> {
    let Some(Value::Number(digits)) = v else { return Err(bad(&format!("`{what}` is missing or not a number"))) };
    if digits.is_empty() || digits.len() > 19 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(bad(&format!("`{what}` is not a whole number")));
    }
    digits.parse().map_err(|_| bad(&format!("`{what}` is not a whole number")))
}

fn hex(s: &str, digits: usize) -> bool {
    s.len() == digits && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn each(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(items)) => items,
        _ => &[],
    }
}
fn members(v: Option<&Value>) -> &[(String, Value)] {
    match v {
        Some(Value::Object(m)) => m,
        _ => &[],
    }
}
fn member<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    v.and_then(|v| v.member(key))
}

/// Where a repository's files come from: a folder (a disk, a USB drive or a share), or the web.
pub trait Source: Sync {
    /// A small file whole, refused past `max_bytes`.
    fn read(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>, String>;
    /// A blob of `size` bytes and this SHA-256 into the file `to`, resuming what an interrupted fetch left there; one
    /// that does not verify is refused and removed. `here` is told how many of its bytes are in `to` as they arrive
    /// (fewer again when a place starts it over).
    fn fetch(&self, sha256: &str, size: u64, to: &Path, here: &mut dyn FnMut(u64)) -> Result<(), String>;
    /// How many blobs to fetch at once: one from a drive, where seeking costs more than it gains (RFC 0050).
    fn at_once(&self) -> usize {
        1
    }
    /// The file itself, where it can be read in place (a folder): no copy is made first. Empty elsewhere.
    fn local(&self, _path: &str) -> Result<PathBuf, String> {
        Ok(PathBuf::new())
    }
    /// Where else the root says its files are, once it verifies: mirrors (copies of the whole tree) and the blob base.
    fn places(&mut self, _mirrors: &[String], _blob_base: &str) {}
}

/// A repository in a folder: the same tree a web host serves, blobs under blobs/<ab>/.
struct Folder {
    root: PathBuf,
}

impl Source for Folder {
    fn read(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        let file = self.local(path)?;
        let m = std::fs::metadata(&file).map_err(|_| bad(&format!("no {path} in {}", self.root.display())))?;
        if m.len() > max_bytes {
            return Err(bad(&format!("{path} is too large")));
        }
        // A pipe or a device says 0 bytes and never ends.
        super::info::read_bounded(&file, max_bytes).ok().filter(|b| b.len() as u64 == m.len()).ok_or_else(|| bad(&format!("{path} cannot be read")))
    }
    fn fetch(&self, sha256: &str, size: u64, to: &Path, here: &mut dyn FnMut(u64)) -> Result<(), String> {
        let file = self.local(&blob_path(sha256))?;
        if std::fs::metadata(&file).map(|m| m.len()).ok() != Some(size) {
            return Err(bad(&format!("the package file is not on this drive, or not the size the index gives: {}", blob_path(sha256))));
        }
        std::fs::copy(&file, to).map_err(|e| format!("filesystem error: cannot copy file: {e}"))?;
        if sha256_file(to) != sha256 {
            let _ = std::fs::remove_file(to);
            return Err(bad(&format!("the package file is not the one the index names: {}", blob_path(sha256))));
        }
        here(size);
        Ok(())
    }
    fn local(&self, path: &str) -> Result<PathBuf, String> {
        // Paths come from the root or are made here from hashes; nothing climbs out.
        if path.is_empty() || path.contains("..") || path.starts_with('/') || path.contains('\\') {
            return Err(bad(&format!("an unsafe path: {path}")));
        }
        Ok(self.root.join(path))
    }
}

/// An HTTP(S) GET of `url` from byte `from` (a Range request when not 0), following redirects; the body goes to the
/// sink as it arrives, with the status, and it returns false to stop; while nothing arrives the sink may be asked with no
/// bytes, before there is a status too. Returns the status (200, or 206 for a range), or an error when the server cannot
/// be reached. The core links no TLS: the host provides this.
pub type Transport = Arc<dyn Fn(&str, u64, &mut dyn FnMut(i32, &[u8]) -> bool) -> Result<i32, String> + Send + Sync>;

static TRANSPORT: Mutex<Option<Transport>> = Mutex::new(None);

pub fn set_transport(transport: Option<Transport>) {
    if let Ok(mut t) = TRANSPORT.lock() {
        *t = transport;
    }
}

fn web_address(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

struct Web {
    base: String,
    blob_base: String,
    mirrors: Vec<String>,
    cancel: Option<Arc<AtomicBool>>,
}

/// Each place's reason, so a failure names them all, not only the last place tried.
fn because(why: &mut String, reason: &str) {
    if !why.is_empty() {
        why.push_str("; ");
    }
    why.push_str(reason);
}

impl Web {
    fn canceled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed))
    }
    /// One GET through the host's transport, stopped when canceled. A server error (5xx) is asked again once, a
    /// second later: a host's passing outage, not the file missing.
    fn get(&self, url: &str, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool) -> Result<i32, String> {
        let t = TRANSPORT.lock().ok().and_then(|t| t.clone()).ok_or("this build cannot fetch from the web")?;
        let mut attempt = 0;
        loop {
            let status = t(url, from, &mut |status, data| !self.canceled() && (data.is_empty() || sink(status, data)))?;
            if !(500..=599).contains(&status) || attempt == 1 || self.canceled() {
                return Ok(status);
            }
            attempt += 1;
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

impl Source for Web {
    // From the base; an index or delta (named by its hash) from each mirror in turn too.
    fn read(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        // HTTPS checks certificate dates, so a clock not known to be right fetches nothing (decided 2026-11-08); a
        // drive or a computer over USB needs no TLS and still works.
        if !super::library::time_known() {
            return Err("this device does not know the time yet: set it (from the network, a paired computer or by hand) before installing from the web".into());
        }
        let mut from = vec![format!("{}{path}", self.base)];
        if path.starts_with("index/") || path.starts_with("revocations/") {
            from.extend(self.mirrors.iter().map(|m| format!("{m}{path}")));
        }
        let mut why = String::new();
        for url in from {
            let mut bytes = Vec::new();
            let mut too_large = false;
            let got = self.get(&url, 0, &mut |answer, data| {
                if answer != 200 {
                    return false;
                }
                if bytes.len() as u64 + data.len() as u64 > max_bytes {
                    too_large = true;
                    return false;
                }
                bytes.extend_from_slice(data);
                true
            });
            match got {
                Err(e) => because(&mut why, &e),
                Ok(_) if too_large => because(&mut why, &format!("{path} is too large at {url}")),
                Ok(200) => return Ok(bytes),
                Ok(status) => because(&mut why, &format!("{url} answered {status}")),
            }
        }
        Err(bad(&format!("cannot fetch {path}: {why}")))
    }
    fn fetch(&self, sha256: &str, size: u64, to: &Path, here: &mut dyn FnMut(u64)) -> Result<(), String> {
        let tail = format!("{}/{sha256}", sha256.get(..2).unwrap_or(sha256));
        let mut from: Vec<String> = self.mirrors.iter().map(|m| format!("{m}blobs/{tail}")).collect();
        if web_address(&self.blob_base) {
            from.push(format!("{}{tail}", self.blob_base));
        }
        from.push(format!("{}blobs/{tail}", self.base));
        let mut why = String::new();
        for url in from {
            match self.fetch_from(&url, sha256, size, to, here) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e) => because(&mut why, &e),
            }
            if self.canceled() {
                break;
            }
        }
        Err(bad(&format!("cannot fetch the package file {sha256}: {why}")))
    }
    fn at_once(&self) -> usize {
        4
    }
    fn places(&mut self, mirrors: &[String], blob_base: &str) {
        for m in mirrors.iter().filter(|m| web_address(m)) {
            self.mirrors.push(if m.ends_with('/') { m.clone() } else { format!("{m}/") });
        }
        self.blob_base = blob_base.to_owned();
    }
}

impl Web {
    /// One place's try: Ok(true) when the file is whole and verifies, Err with the reason otherwise.
    fn fetch_from(&self, url: &str, sha256: &str, size: u64, to: &Path, here: &mut dyn FnMut(u64)) -> Result<bool, String> {
        use std::io::Write;
        // Resumed from what is there already: the hash says whether the whole is right.
        let mut have = std::fs::metadata(to).map(|m| m.len()).unwrap_or(0);
        if have > size {
            let _ = std::fs::remove_file(to);
            have = 0;
        }
        here(have);
        let mut out = std::fs::OpenOptions::new().create(true).append(true).open(to).ok();
        let status = if have == size {
            206
        } else {
            let mut first = true;
            let got = self.get(url, have, &mut |answer, data| {
                if answer != 200 && answer != 206 {
                    return false;
                }
                // A 200 to a range is the whole file again: what was there goes first.
                if first && answer == 200 && have > 0 {
                    out = std::fs::File::create(to).ok();
                    have = 0;
                }
                first = false;
                if have + data.len() as u64 > size {
                    return false;
                }
                have += data.len() as u64;
                here(have);
                out.as_mut().is_some_and(|f| f.write_all(data).is_ok())
            });
            match got {
                // A connection lost midway (an error from libcurl, a status from NSURLSession): what came is kept, judged below.
                Err(_) if !first => 206,
                got => got?,
            }
        };
        drop(out);
        if status != 200 && status != 206 {
            return Err(format!("{url} answered {status}"));
        }
        if have < size {
            return Err(format!("the download from {url} was cut short; installing again resumes it"));
        }
        if sha256_file(to) == sha256 {
            return Ok(true);
        }
        let _ = std::fs::remove_file(to); // a mirror's bad copy: refused, and the next one tried
        here(0);
        Err(format!("{url} served a file that is not the one the index names"))
    }
}

/// A repository on the web at `base`: the root and index from there, the index from the mirrors when it is not; blobs
/// from the mirrors in turn, then the blob base, then the base itself, each checked by its hash. `cancel` stops it.
pub fn web(base: &str, cancel: Option<Arc<AtomicBool>>) -> Result<Box<dyn Source>, String> {
    if !web_address(base) || base.len() > 4096 {
        return Err("a repository on the web is an https:// or http:// address".into());
    }
    let base = if base.ends_with('/') { base.to_owned() } else { format!("{base}/") };
    Ok(Box::new(Web { base, blob_base: String::new(), mirrors: vec![], cancel }))
}

/// A repository in a folder.
pub fn folder(root: &Path) -> Result<Box<dyn Source>, String> {
    if !root.join("repository.json").is_file() {
        return Err(format!("not a repository: no repository.json in {}", root.display()));
    }
    Ok(Box::new(Folder { root: root.to_path_buf() }))
}

/// A blob's path in a repository: blobs/<first two hex digits>/<sha256>.
pub fn blob_path(sha256: &str) -> String {
    format!("blobs/{}/{sha256}", sha256.get(..2).unwrap_or(sha256))
}

/// Whether a repository ID can name a file: letters, digits, '.', '-' and '_', at most 64, not starting with '.'.
pub fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.starts_with('.') && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

/// A revocation list entry (RFC 0031): a key, a package version or a build, with its reason and date.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Revoked {
    pub key: String,
    pub id: String,
    pub version: String,
    pub sha256: String,
    pub reason: String,
    pub date: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Revocations {
    pub keys: Vec<Revoked>,
    pub versions: Vec<Revoked>,
    pub builds: Vec<Revoked>,
}

/// A revocation list's JSON read and checked; one that is not whole and well formed is refused.
pub fn revocations(json: &[u8]) -> Result<Revocations, String> {
    let d = parse(json, "the revocation list")?;
    if required(d.member("format"), "revocation list: format")? != "oscairn.repository-revocations" || number(d.member("version"), "revocation list: version")? != 1 {
        return Err(bad("the revocation list is not format oscairn.repository-revocations, version 1"));
    }
    // Each of the three lists must be there, each entry whole: nothing is read as "nothing revoked".
    let entries = |list: &str, read: &dyn Fn(&Value, &mut Revoked) -> Result<(), String>| -> Result<Vec<Revoked>, String> {
        let Some(Value::Array(items)) = d.member(list) else { return Err(bad(&format!("the revocation list has no `{list}` list"))) };
        let mut out = Vec::new();
        for e in items {
            if !matches!(e, Value::Object(_)) {
                return Err(bad(&format!("an entry in `{list}` is not an object")));
            }
            let mut r = Revoked::default();
            read(e, &mut r)?;
            r.reason = required(e.member("reason"), "revocation list: reason")?;
            r.date = required(e.member("date"), "revocation list: date")?;
            let t = r.date.as_bytes();
            if r.reason.is_empty() || t.len() != 10 || t.get(4) != Some(&b'-') || t.get(7) != Some(&b'-') || !t.iter().all(|&c| c == b'-' || c.is_ascii_digit()) {
                return Err(bad(&format!("an entry in `{list}` has no reason, or a date that is not YYYY-MM-DD")));
            }
            out.push(r);
        }
        Ok(out)
    };
    Ok(Revocations {
        keys: entries("keys", &|e, r| {
            r.key = required(e.member("key"), "revocation list: key")?;
            if !hex(&r.key, 64) {
                return Err(bad("a revoked key is not 64 lowercase hex digits"));
            }
            Ok(())
        })?,
        versions: entries("versions", &|e, r| {
            r.id = required(e.member("id"), "revocation list: id")?;
            r.version = required(e.member("version"), "revocation list: version")?;
            if r.id.is_empty() || r.version.is_empty() {
                return Err(bad("a withdrawn version has no package ID or version"));
            }
            Ok(())
        })?,
        builds: entries("builds", &|e, r| {
            r.sha256 = required(e.member("sha256"), "revocation list: sha256")?;
            if !hex(&r.sha256, 64) {
                return Err(bad("a revoked build's sha256 is not 64 lowercase hex digits"));
            }
            Ok(())
        })?,
    })
}

/// The revocation lists kept in a folder (<repository>.revocations.json, beside the kept index); one that no longer
/// reads is left out until the next listing keeps it again.
pub fn kept_revocations(folder: &Path) -> Vec<Revocations> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().map_while(Result::ok) {
        let file = entry.path();
        if !entry.file_name().to_string_lossy().ends_with(".revocations.json") || !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= 4 << 20) {
            continue;
        }
        if let Ok(r) = revocations(&std::fs::read(&file).unwrap_or_default()) {
            out.push(r);
        }
    }
    out
}

/// A piece of a release (RFC 0031, "Pieces: the format").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    pub sha256: String,
    pub kind: String,
    pub path: String,
    pub platform: String,
    pub size: u64,
    pub installed: u64,
}

/// A pieces list's JSON read and checked: format oscairn.repository-pieces version 1, each piece whole, its path a
/// safe archive path given once, its platform a known one; refused otherwise.
pub fn pieces(json: &[u8]) -> Result<Vec<Piece>, String> {
    if json.len() as u64 > MAX_PIECES {
        return Err(bad("a pieces list is too large"));
    }
    let d = parse(json, "a pieces list")?;
    if required(d.member("format"), "pieces: format")? != "oscairn.repository-pieces" || number(d.member("version"), "pieces: version")? != 1 {
        return Err(bad("a pieces list is not format oscairn.repository-pieces, version 1"));
    }
    let Some(Value::Array(list)) = d.member("pieces") else { return Err(bad("a pieces list lists no pieces")) };
    let mut out: Vec<Piece> = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    for e in list {
        let e = Some(e);
        let p = Piece {
            sha256: required(member(e, "sha256"), "pieces: sha256")?,
            kind: required(member(e, "type"), "pieces: type")?,
            path: required(member(e, "path"), "pieces: path")?,
            platform: text(member(e, "platform"), "pieces: platform", true)?,
            size: number(member(e, "size"), "pieces: size")?,
            installed: number(member(e, "installed"), "pieces: installed")?,
        };
        if !hex(&p.sha256, 64)
            || (p.kind != "file" && p.kind != "zip")
            || !oscairn_package::rules::safe_path(&p.path)
            || (!p.platform.is_empty() && !oscairn_package::rules::known_platform(&p.platform))
            || p.size > MAX_PIECE_BYTES
            || p.installed > MAX_PIECE_BYTES
            || (p.kind == "file" && p.size != p.installed)
            || !paths.insert(p.path.clone())
            || out.len() >= MAX_PIECE_COUNT
        {
            return Err(bad(&format!("a piece is malformed, too large or listed twice: {}", p.path)));
        }
        out.push(p);
    }
    Ok(out)
}

/// Dotted versions compared part by part, numbers as numbers, words after them: is a older than b? (assets::older, which
/// asset libraries' minimum versions use too.)
pub fn older(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<String> { v.split(['.', '-', '+']).map(String::from).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).map_or("0", String::as_str), y.get(i).map_or("0", String::as_str));
        let number = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        let (pn, qn) = (number(p), number(q));
        if pn && qn {
            let trim = |s: &str| -> String {
                let t = s.trim_start_matches('0');
                if t.is_empty() {
                    "0".into()
                } else {
                    t.into()
                }
            };
            let (pv, qv) = (trim(p), trim(q));
            if pv.len() != qv.len() {
                return pv.len() < qv.len();
            }
            if pv != qv {
                return pv < qv;
            }
        } else if pn != qn {
            return pn; // a number before a word, as the index builder orders them
        } else if p != q {
            return p < q;
        }
    }
    false
}

/// A release in a repository's index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Version {
    pub version: String,
    pub channel: String,
    pub yanked: String,
    /// requires.oscairn, the oldest Oscairn it runs on, empty for any.
    pub needs: String,
    pub manifest_sha256: String,
    pub pieces_sha256: String,
    pub pieces_size: u64,
    /// It brings plugin builds.
    pub code: bool,
    pub platforms: Vec<String>,
    /// On this platform: download, and installed.
    pub size: u64,
    pub installed: u64,
    pub types: Vec<(String, u64)>,
    pub dependencies: Vec<(String, String)>,
    /// RFC 0052: soft relation to a plugin package (id, optional least version).
    pub models_for: Option<(String, String)>,
    /// The platforms with a ready-made archive; one empty name for a package with no builds whose archive exists.
    pub exports: Vec<String>,
    pub manifest_size: u64,
    pub signature_size: u64,
    pub signature_sha256: String,
    pub parts: Vec<Part>,
    /// The plugin versions it brings (RFC 0031, "Finding missing plugins").
    pub plugins: Vec<PluginOffer>,
}

/// A plugin version a release brings, and the platforms it has a build for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginOffer {
    pub format: String,
    pub id: String,
    pub version: String,
    pub platforms: Vec<String>,
}

/// One RFC 0052 catalog entry: a type, a plain item ID and the content SHA-256.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TypedItem {
    pub r#type: String,
    pub id: String,
    pub sha256: String,
}

/// Index version 2's part of a release (RFC 0050): kind, role, ID, version, items (a library's), size and installed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub kind: String,
    pub role: String,
    pub id: String,
    pub version: String,
    pub items: u64,
    pub size: u64,
    pub installed: u64,
    /// RFC 0052's catalog entries, at most 4096 per part.
    pub typed: Vec<TypedItem>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub license: String,
    pub publisher_id: String,
    pub publisher_name: String,
    pub publisher_key: String,
    pub tags: Vec<String>,
    pub versions: Vec<Version>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    pub repository: String,
    pub name: String,
    pub root_key: String,
    pub index_key: String,
    pub blob_base: String,
    pub serial: u64,
    /// The index's version, 2 for packages with parts (RFC 0050).
    pub format: u64,
    pub mirrors: Vec<String>,
    pub packages: Vec<Package>,
    pub revoked: Revocations,
    /// Its revocation list as published.
    pub revocations_json: Vec<u8>,
}

/// Why this device cannot install a version, or empty: it needs a newer system than `system`, or brings code with no
/// build for `platform`.
pub fn incompatible(v: &Version, system: &str, platform: &str) -> String {
    if !v.needs.is_empty() && older(system, &v.needs) {
        return format!("it needs a system update: Oscairn {} or later", v.needs);
    }
    if v.code && !v.platforms.iter().any(|p| p == platform) {
        return format!("it has no build for this device ({platform})");
    }
    String::new()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A gzip file's contents, refused past `max_bytes` or when its CRC or length does not hold.
pub fn gunzip(gz: &[u8], max_bytes: u64) -> Result<Vec<u8>, String> {
    use miniz_oxide::inflate::core::{decompress, DecompressorOxide};
    use miniz_oxide::inflate::TINFLStatus;
    const DICTIONARY: usize = 32768; // TINFL_LZ_DICT_SIZE
    let at_ = |i: usize| gz.get(i).copied().unwrap_or(0);
    if gz.len() < 18 || at_(0) != 0x1f || at_(1) != 0x8b || at_(2) != 8 {
        return Err(bad("the index is not gzip"));
    }
    let flags = at_(3);
    let mut at = 10usize;
    if flags & 4 != 0 {
        if at + 2 > gz.len() {
            return Err(bad("the index is cut short"));
        }
        at += 2 + (usize::from(at_(at)) | usize::from(at_(at + 1)) << 8);
    }
    for t in [8u8, 16] {
        if flags & t != 0 {
            while at < gz.len() && at_(at) != 0 {
                at += 1;
            }
            at += 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    if at + 8 > gz.len() {
        return Err(bad("the index is cut short"));
    }
    let mut inflator = DecompressorOxide::new();
    let mut dictionary = vec![0u8; DICTIONARY];
    let mut offset = 0usize;
    let input = gz.get(at..gz.len() - 8).unwrap_or_default();
    let mut next = 0usize;
    let mut out = Vec::new();
    loop {
        let (status, used, made) = decompress(&mut inflator, input.get(next..).unwrap_or_default(), &mut dictionary, offset, 0);
        next += used;
        out.extend_from_slice(dictionary.get(offset..offset + made).unwrap_or_default());
        if out.len() as u64 > max_bytes {
            return Err(bad("the index is too large"));
        }
        offset = (offset + made) & (DICTIONARY - 1);
        match status {
            TINFLStatus::Done => break,
            TINFLStatus::HasMoreOutput => {}
            _ => return Err(bad("the index is damaged")),
        }
    }
    let trailer = at + next;
    if trailer + 8 > gz.len() {
        return Err(bad("the index is cut short"));
    }
    let word = |i: usize| u32::from_le_bytes([at_(trailer + i), at_(trailer + i + 1), at_(trailer + i + 2), at_(trailer + i + 3)]);
    if word(0) != crc32(&out) || word(4) != out.len() as u32 {
        return Err(bad("the index is damaged"));
    }
    Ok(out)
}

/// sheredom's json_write_minified: strings with `"`, `\`, and \b \f \n \r \t escaped and every other byte as it is,
/// numbers as written.
fn minified(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => out.extend_from_slice(n.as_bytes()),
        Value::String(s) => string(s, out),
        Value::Array(items) => {
            out.push(b'[');
            for (i, e) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                minified(e, out);
            }
            out.push(b']');
        }
        Value::Object(members) => {
            out.push(b'{');
            for (i, (k, e)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                string(k, out);
                out.push(b':');
                minified(e, out);
            }
            out.push(b'}');
        }
    }
}
fn string(s: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for &c in s.as_bytes() {
        match c {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            8 => out.extend_from_slice(b"\\b"),
            12 => out.extend_from_slice(b"\\f"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            c => out.push(c),
        }
    }
    out.push(b'"');
}
/// A value as the C++ keeps an index record: written minified, as a C string (to its first NUL).
fn record_text(v: &Value) -> Vec<u8> {
    let mut out = write_minified(v);
    if let Some(nul) = out.iter().position(|&b| b == 0) {
        out.truncate(nul);
    }
    out
}

/// A value written as sheredom's json_write_minified writes it.
pub fn write_minified(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    minified(v, &mut out);
    out
}

/// What the caller learns of the root while it is read, so a refusal can name it: its key as soon as it is read, and its
/// name once its signatures verify.
#[derive(Default)]
pub struct Seen {
    pub root_key: String,
    pub name: String,
}

/// Reads and checks the root, the index key, the revocation list and the index (repository.h's `open`). `trusted` holds
/// the root keys this device trusts for repositories and `revoked` the keys it has revoked. With a `cache` folder, the
/// index last read from this repository is kept there: used again while the root's serial is the same, and brought up
/// to date by the delta the root names from its serial, else fetched whole. `expected`, when not empty, holds the only
/// root keys this source may have. An index key revoked by a list kept in `cache` from this root key is refused too.
pub fn open(source: &mut dyn Source, trusted: &[String], revoked: &[String], seen: &mut Seen, cache: Option<&Path>, expected: &[String]) -> Result<Index, String> {
    let root_bytes = source.read("repository.json", MAX_ROOT)?;
    let root = parse(&root_bytes, "repository.json")?;
    let r = Some(&root);
    if required(member(r, "format"), "format")? != "oscairn.repository" || number(member(r, "version"), "version")? != 1 {
        return Err(bad("repository.json is not format oscairn.repository, version 1"));
    }
    let mut index = Index { format: 1, ..Index::default() };
    index.repository = required(member(r, "repository"), "repository")?;
    index.name = required(member(r, "name"), "name")?;
    index.serial = number(member(r, "serial"), "serial")?;
    index.root_key = required(member(r, "rootKey"), "rootKey")?;
    seen.root_key = index.root_key.clone();
    let index_key = member(r, "indexKey");
    index.index_key = required(member(index_key, "key"), "indexKey.key")?;
    let delegation = Signature { key: index.root_key.clone(), signature: required(member(index_key, "signature"), "indexKey.signature")? };
    if !hex(&index.root_key, 64) || !hex(&index.index_key, 64) || !hex(&delegation.signature, 128) {
        return Err(bad("its keys are malformed"));
    }
    index.blob_base = text(member(r, "blobBase"), "blobBase", true)?;
    for m in each(member(r, "mirrors")) {
        index.mirrors.push(required(Some(m), "mirrors")?);
    }

    // Trust: the root key is one this device trusts for repositories, it signed the index key, and the index key signed
    // this root. A revoked key is never accepted. The signatures are checked first, so an untrusted root is offered only
    // when it is whole, with the name its key signed.
    let fingerprint = key_id(&index.root_key);
    // An address is the repository recorded for it, by its key.
    if !expected.is_empty() && !expected.contains(&index.root_key) {
        let recorded: Vec<String> = expected.iter().map(|k| key_id(k)).collect();
        return Err(bad(&format!("its root key is {fingerprint}, not the one this device has for it ({}); nothing from it was used", recorded.join(" or "))));
    }
    for key in [&index.root_key, &index.index_key] {
        if revoked.contains(key) {
            return Err(bad(&format!("it is signed by a revoked key ({})", key_id(key))));
        }
    }
    // An index key a list this device kept revokes stays revoked: whoever stole it could sign a newer root whose own list
    // leaves it out. Every list from this root key counts, as such a root could claim another repository ID.
    for list in cache.map(|c| kept_revocations(&c.join(&index.root_key))).unwrap_or_default() {
        if let Some(k) = list.keys.iter().find(|k| k.key == index.index_key) {
            return Err(bad(&format!("its index key {} was revoked by this repository ({}); nothing from it was used", key_id(&k.key), k.reason)));
        }
    }
    if !verify(&delegation, &index_message(format!("{}\n", index.index_key).as_bytes())) {
        return Err(bad("its index key is not signed by its root key"));
    }
    let signature_bytes = source.read("repository.sig", MAX_SIGNATURES)?;
    let signature_doc = match json::preflight(&signature_bytes, 4).is_none().then(|| json::parse(&signature_bytes)).flatten() {
        Some(v @ Value::Array(_)) => v,
        _ => return Err(bad("repository.sig is not a list of signatures")),
    };
    let list = signatures(Some(&signature_doc)).map_err(|e| bad(&format!("repository.sig: {e}")))?;
    let mut by_index_key = false;
    for s in &list {
        if !verify(s, &index_message(&root_bytes)) {
            return Err(bad(&format!("its root's signature does not verify ({})", key_id(&s.key))));
        }
        by_index_key = by_index_key || s.key == index.index_key;
    }
    if !by_index_key {
        return Err(bad("its root is not signed by its index key"));
    }
    seen.name = index.name.clone();
    if !trusted.contains(&index.root_key) {
        return Err(format!("not a repository this device trusts: its root key is {fingerprint}; trust that key for repositories to use it"));
    }

    source.places(&index.mirrors, &index.blob_base);
    // A file the root names by its hash and size: index/<sha256><suffix>.
    let named = |source: &mut dyn Source, entry: Option<&Value>, suffix: &str| -> Result<Vec<u8>, String> {
        let path = required(member(entry, "path"), "path")?;
        let sha = required(member(entry, "sha256"), "sha256")?;
        let size = number(member(entry, "size"), "size")?;
        if !hex(&sha, 64) || path != format!("index/{sha}{suffix}") || size > MAX_INDEX_GZ {
            return Err(bad("its root names its index files wrongly"));
        }
        let gz = source.read(&path, size)?;
        if gz.len() as u64 != size || sha256_hex(&gz) != sha {
            return Err(bad(&format!("{path} is not the one its root names (changed or damaged)")));
        }
        gunzip(&gz, MAX_INDEX)
    };
    // The revocation list, named by its hash in this signed root and so signed with it, rides the root's serial. One
    // missing or malformed refuses the repository: it never reads as "nothing revoked".
    {
        let listed = member(r, "revocations");
        if !matches!(listed, Some(Value::Object(_))) {
            return Err(bad("its root names no revocation list"));
        }
        let path = required(member(listed, "path"), "revocations.path")?;
        let sha = required(member(listed, "sha256"), "revocations.sha256")?;
        let size = number(member(listed, "size"), "revocations.size")?;
        if !hex(&sha, 64) || path != format!("revocations/{sha}.json") || size > MAX_ROOT * 4 {
            return Err(bad("its root names its revocation list wrongly"));
        }
        // The list kept from the last read (beside the kept index) when it is this one, by its hash.
        if let Some(cache) = cache.filter(|_| plain_id(&index.repository)) {
            let kept = cache.join(&index.root_key).join(format!("{}.revocations.json", index.repository));
            if std::fs::metadata(&kept).is_ok_and(|m| m.is_file() && m.len() == size) {
                if let Ok(before) = std::fs::read(&kept) {
                    if sha256_hex(&before) == sha {
                        index.revocations_json = before;
                    }
                }
            }
        }
        if index.revocations_json.is_empty() {
            index.revocations_json = source.read(&path, size)?;
        }
        if index.revocations_json.len() as u64 != size || sha256_hex(&index.revocations_json) != sha {
            return Err(bad(&format!("{path} is not the one its root names (changed or damaged)")));
        }
        index.revoked = revocations(&index.revocations_json)?;
        for k in &index.revoked.keys {
            if k.key == index.root_key || k.key == index.index_key {
                return Err(bad(&format!("its own revocation list revokes the key that signed it ({})", key_id(&k.key))));
            }
        }
    }
    // The index this device read last from this repository, if any: used again at the same serial, or brought up to
    // date by the delta the root names from its serial. Kept by the root key as well as the ID the root claims.
    let plain = plain_id(&index.repository);
    let folder = cache.map(|c| c.join(&index.root_key));
    let cached = folder.as_ref().filter(|_| plain).map(|f| f.join(format!("{}.index.json", index.repository)));
    let mut text_: Vec<u8> = Vec::new();
    let mut kept_serial = 0u64;
    if let Some(cached) = &cached {
        // A kept index or delta that does not hold: the whole index instead.
        if let Ok(Some(t)) = kept(source, &root, &index, cached, &named, &mut kept_serial) {
            text_ = t;
        }
    }
    if text_.is_empty() {
        text_ = named(source, member(r, "index"), ".json.gz")?;
    }
    read_packages(&mut index, &parse(&text_, "the index")?)?;
    // Kept for the next refresh once it has all been read; never over a newer one.
    if let (Some(cached), Some(folder)) = (&cached, &folder) {
        if kept_serial <= index.serial {
            let _ = std::fs::create_dir_all(folder);
            let partial = folder.join(format!(".{}.partial", index.repository));
            let _ = std::fs::write(&partial, &text_);
            let _ = std::fs::rename(&partial, cached);
        }
    }
    Ok(index)
}

/// The index last read from the repository with this root key, with no network: none when there is none, when it is
/// older than the serial `seen` of it, or when the key keeps more than one and which is this address's is not known.
pub fn open_kept(cache: &Path, root_key: &str, seen: &BTreeMap<String, u64>) -> Result<Option<Index>, String> {
    if !hex(root_key, 64) {
        return Ok(None); // a path from a key: 64 hex digits only
    }
    let Ok(dir) = std::fs::read_dir(cache.join(root_key)) else { return Ok(None) };
    let mut files = dir.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".index.json")));
    let (Some(file), None) = (files.next(), files.next()) else { return Ok(None) };
    if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_INDEX) {
        return Ok(None);
    }
    let doc = parse(&std::fs::read(&file).map_err(|e| e.to_string())?, "the kept index")?;
    let mut index = Index { format: 1, root_key: root_key.to_owned(), ..Index::default() };
    index.repository = required(doc.member("repository"), "repository")?;
    index.serial = number(doc.member("serial"), "serial")?;
    if seen.get(&index.repository).is_some_and(|&had| index.serial < had) {
        return Ok(None);
    }
    read_packages(&mut index, &doc)?;
    Ok(Some(index))
}

/// The plugins a release lists. Only a lookup reads them, so an entry that is not {format,id,version,platforms} is left
/// out: it hides that plugin from lookups, never the repository from the Catalog.
fn plugin_offers(v: Option<&Value>) -> Vec<PluginOffer> {
    let one = |x: &Value| -> Option<PluginOffer> {
        let text = |k: &str| required(x.member(k), k).ok().filter(|s| plain_id(s));
        let platforms = each(x.member("platforms")).iter().take(64).filter_map(|p| required(Some(p), "platforms").ok()).collect();
        Some(PluginOffer { format: text("format").filter(|f| f == "clap" || f == "lv2")?, id: plugin_text(x.member("id"))?, version: plugin_text(x.member("version"))?, platforms })
    };
    each(v).iter().take(4096).filter_map(one).collect()
}

/// A plugin's ID or version as a manifest may hold it (an LV2 one is a URI).
fn plugin_text(v: Option<&Value>) -> Option<String> {
    required(v, "plugins").ok().filter(|s| plugin_token(s))
}

/// Whether text can be a plugin's ID or version: 1 to 256 bytes, no space or control character.
pub fn plugin_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The packages of an index document, which must be the one `index` names.
fn read_packages(index: &mut Index, doc: &Value) -> Result<(), String> {
    let d = Some(doc);
    if required(member(d, "format"), "format")? != "oscairn.repository-index" {
        return Err(bad("the index is not format oscairn.repository-index"));
    }
    index.format = number(member(d, "version"), "version")?;
    if index.format != 1 && index.format != 2 {
        return Err(bad(&format!("the index is version {}, which this system does not read: it needs an update", index.format)));
    }
    if required(member(d, "repository"), "repository")? != index.repository || number(member(d, "serial"), "serial")? != index.serial {
        return Err(bad("the index is not the root's"));
    }
    let this_platform = oscairn_package::rules::platform();
    for p in each(member(d, "packages")) {
        let p = Some(p);
        let mut package = Package { id: required(member(p, "id"), "id")?, name: required(member(p, "name"), "name")?, ..Package::default() };
        package.summary = text(member(p, "summary"), "summary", true)?;
        package.license = text(member(p, "license"), "license", true)?;
        for t in each(member(p, "tags")) {
            package.tags.push(required(Some(t), "tags")?);
        }
        let publisher = member(p, "publisher");
        package.publisher_id = required(member(publisher, "id"), "publisher.id")?;
        package.publisher_name = required(member(publisher, "name"), "publisher.name")?;
        package.publisher_key = required(member(publisher, "key"), "publisher.key")?;
        if !hex(&package.publisher_key, 16) {
            return Err(bad(&format!("a publisher's key is malformed: {}", package.id)));
        }
        for v in each(member(p, "versions")) {
            let v = Some(v);
            let mut version = Version {
                version: required(member(v, "version"), "version")?,
                channel: text(member(v, "channel"), "channel", true)?,
                yanked: text(member(v, "yanked"), "yanked", true)?,
                needs: text(member(member(v, "requires"), "oscairn"), "requires.oscairn", true)?,
                manifest_sha256: required(member(member(v, "manifest"), "sha256"), "manifest.sha256")?,
                ..Version::default()
            };
            let wrong = |version: &Version| bad(&format!("a version's files are named wrongly: {} {}", package.id, version.version));
            if index.format == 2 {
                // A package with parts (RFC 0050): its manifest and signature by hash and size, which the device fetches first.
                version.manifest_size = number(member(member(v, "manifest"), "size"), "manifest.size")?;
                version.signature_sha256 = required(member(member(v, "signature"), "sha256"), "signature.sha256")?;
                version.signature_size = number(member(member(v, "signature"), "size"), "signature.size")?;
                if !hex(&version.manifest_sha256, 64) || !hex(&version.signature_sha256, 64) || version.manifest_size > (16 << 20) || version.signature_size > 4096 {
                    return Err(wrong(&version));
                }
                for q in each(member(v, "parts")) {
                    let q = Some(q);
                    let typed = match member(q, "typed") {
                        None => Vec::new(),
                        Some(Value::Array(items)) => {
                            if items.len() > 4096 {
                                return Err(bad("a library part has more than 4096 typed items"));
                            }
                            items
                                .iter()
                                .map(|item| {
                                    if !matches!(item, Value::Object(_)) {
                                        return Err(bad("a typed item is not {type,id,sha256} with a plain ID and SHA-256"));
                                    }
                                    let item_type = required(member(Some(item), "type"), "parts.typed.type")?;
                                    let id = required(member(Some(item), "id"), "parts.typed.id")?;
                                    let sha256 = required(member(Some(item), "sha256"), "parts.typed.sha256")?;
                                    let clean = |s: &str, max: usize| {
                                        !s.is_empty()
                                            && s.len() <= max
                                            && !s.bytes().any(|c| c < 0x20 || c == 0x7f)
                                    };
                                    if !clean(&item_type, 128) || !clean(&id, 64) || !plain_id(&id) || !hex(&sha256, 64) {
                                        return Err(bad("a typed item is not {type,id,sha256} with a plain ID and SHA-256"));
                                    }
                                    Ok(TypedItem { r#type: item_type, id, sha256 })
                                })
                                .collect::<Result<Vec<_>, String>>()?
                        }
                        Some(_) => return Err(bad("`parts.typed` is not an array")),
                    };
                    version.parts.push(Part {
                        kind: required(member(q, "kind"), "parts.kind")?,
                        role: required(member(q, "role"), "parts.role")?,
                        id: required(member(q, "id"), "parts.id")?,
                        version: required(member(q, "version"), "parts.version")?,
                        items: if member(q, "items").is_some() { number(member(q, "items"), "parts.items")? } else { 0 },
                        size: number(member(q, "size"), "parts.size")?,
                        installed: number(member(q, "installed"), "parts.installed")?,
                        typed,
                    });
                }
            } else {
                // A release in pieces (RFC 0031); a whole archive (`archive`, before 2026-11-12) is not read.
                let listed = member(v, "pieces");
                version.pieces_sha256 = required(member(listed, "sha256"), "pieces.sha256")?;
                version.pieces_size = number(member(listed, "size"), "pieces.size")?;
                if !hex(&version.manifest_sha256, 64) || !hex(&version.pieces_sha256, 64) || version.pieces_size > MAX_PIECES {
                    return Err(wrong(&version));
                }
            }
            for (kind, n) in members(member(v, "types")) {
                let count = number(Some(n), "types")?;
                version.types.push((kind.clone(), count));
                if (kind == "clap" || kind == "lv2") && count != 0 {
                    version.code = true;
                }
            }
            for dep in each(member(member(v, "requires"), "packages")) {
                version.dependencies.push((required(member(Some(dep), "id"), "requires.packages.id")?, required(member(Some(dep), "version"), "requires.packages.version")?));
            }
            if let Some(mf) = member(v, "modelsFor").filter(|x| !matches!(x, Value::Null)) {
                let (mid, mver) = match mf {
                    Value::String(s) => (s.clone(), String::new()),
                    Value::Object(_) => (required(member(Some(mf), "id"), "modelsFor.id")?, text(member(Some(mf), "version"), "modelsFor.version", true)?),
                    _ => return Err(bad(&format!("a version's modelsFor is not a package ID or object: {} {}", package.id, version.version))),
                };
                if !plain_id(&mid) || mid == package.id || (!mver.is_empty() && !plain_id(&mver)) {
                    return Err(bad(&format!("a version's modelsFor is malformed: {} {}", package.id, version.version)));
                }
                version.models_for = Some((mid, mver));
            }
            let sizes = |version: &mut Version, s: &Value| -> Result<(), String> {
                version.size = version.size.wrapping_add(number(s.member("size"), "size")?);
                version.installed = version.installed.wrapping_add(number(s.member("installed"), "installed")?);
                Ok(())
            };
            for (name, s) in members(member(v, "platforms")) {
                version.platforms.push(name.clone());
                if *name == this_platform {
                    sizes(&mut version, s)?;
                }
            }
            if let Some(common) = member(v, "common") {
                sizes(&mut version, common)?;
            }
            // noExport: absent when every ready-made archive exists, true when none does, else the platforms whose archive does not.
            match member(v, "noExport") {
                None | Some(Value::Null) => version.exports = if version.platforms.is_empty() { vec![String::new()] } else { version.platforms.clone() },
                Some(Value::Array(none)) => {
                    let mut missing = Vec::new();
                    for p in none {
                        missing.push(required(Some(p), "noExport")?);
                    }
                    version.exports = version.platforms.iter().filter(|p| !missing.contains(p)).cloned().collect();
                }
                Some(Value::Bool(true)) => {}
                Some(_) => return Err(bad(&format!("a version's noExport is not true or a list of platforms: {} {}", package.id, version.version))),
            }
            version.plugins = plugin_offers(member(v, "plugins"));
            package.versions.push(version);
        }
        index.packages.push(package);
    }
    Ok(())
}

type Named<'a> = dyn Fn(&mut dyn Source, Option<&Value>, &str) -> Result<Vec<u8>, String> + 'a;

/// The kept index at this serial, or brought up to it by the root's delta; none to fetch the whole.
fn kept(source: &mut dyn Source, root: &Value, index: &Index, cached: &Path, named: &Named, kept_serial: &mut u64) -> Result<Option<Vec<u8>>, String> {
    if !std::fs::metadata(cached).is_ok_and(|m| m.is_file() && m.len() <= MAX_INDEX) {
        return Ok(None);
    }
    let before = std::fs::read(cached).map_err(|e| e.to_string())?;
    let old = parse(&before, "the kept index")?;
    let serial = number(old.member("serial"), "serial")?;
    if required(old.member("repository"), "repository")? != index.repository {
        return Ok(None);
    }
    if serial > index.serial {
        *kept_serial = serial; // an older root, which see() refuses: the newer kept index stays
        return Ok(None);
    }
    if serial == index.serial {
        return Ok(Some(before));
    }
    let mut delta = None;
    for x in each(root.member("deltas")) {
        if x.member("from").is_some() && number(x.member("from"), "from")? == serial {
            delta = Some(x);
        }
    }
    let Some(delta) = delta else { return Ok(None) };
    let change = parse(&named(source, Some(delta), ".delta.gz")?, "the delta")?;
    let c = Some(&change);
    if required(member(c, "format"), "format")? != "oscairn.repository-delta"
        || number(member(c, "version"), "version")? != 1
        || required(member(c, "repository"), "repository")? != index.repository
        || number(member(c, "from"), "from")? != serial
        || number(member(c, "serial"), "serial")? != index.serial
    {
        return Err(bad("the delta is not the root's"));
    }
    // Each package record the delta holds replaces the kept one; those removed go.
    let mut records: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for p in each(old.member("packages")).iter().chain(each(member(c, "packages"))) {
        let json = record_text(p);
        records.insert(required(p.member("id"), "id")?, json);
    }
    for id in each(member(c, "removed")) {
        records.remove(&required(Some(id), "removed")?);
    }
    let mut text_ = format!(
        "{{\"format\":\"oscairn.repository-index\",\"version\":{},\"repository\":{},\"serial\":{},\"packages\":[",
        number(old.member("version"), "version")?,
        json::quote(&index.repository),
        index.serial
    )
    .into_bytes();
    for (i, json) in records.values().enumerate() {
        if i > 0 {
            text_.push(b',');
        }
        text_.extend_from_slice(json);
    }
    text_.extend_from_slice(b"]}");
    Ok(Some(text_))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A pipe (or a device) in a repository's folder says it holds 0 bytes, and reading it never ends.
    #[cfg(unix)]
    #[test]
    #[allow(unsafe_code)]
    fn a_repositorys_file_that_is_no_file_is_refused() {
        let root = std::env::temp_dir().join(format!("oscairn-no-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let pipe = std::ffi::CString::new(root.join("repository.sig").into_os_string().into_encoded_bytes()).unwrap();
        // Not the mkfifo program: a process started here holds the other tests' sockets for a moment.
        // SAFETY: a NUL-terminated path, read during the call.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let (told, answer) = std::sync::mpsc::channel();
        let mut folder = Folder { root: root.clone() };
        std::thread::spawn(move || told.send(folder.read("repository.sig", 4096).is_err()));
        assert_eq!(answer.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_connection_lost_midway_keeps_what_came_and_resumes() {
        let to = std::env::temp_dir().join(format!("oscairn-lost-midway-{}", std::process::id()));
        let _ = std::fs::remove_file(&to);
        std::fs::write(&to, b"").unwrap();
        set_transport(Some(Arc::new(|url, from, sink| {
            if url.starts_with("https://down/") {
                return Err(format!("cannot reach {url}"));
            }
            assert!(sink(0, &[]), "asked before the server answered, it goes on");
            let rest = b"0123456789".get(from as usize..).unwrap();
            if from == 0 {
                sink(200, &rest[..4]);
                return Err(format!("cannot reach {url}")); // as libcurl ends it
            }
            sink(206, rest);
            Ok(206)
        })));
        let sha = "84d89877f0d4041efb6bf91a16f0248f2fd573e6af05c19f96bedb9f882f7882";
        let lost = web("https://up/", None).unwrap().fetch(sha, 10, &to, &mut |_| {}).unwrap_err();
        assert!(lost.contains("cut short; installing again resumes it") && !lost.contains("cannot reach"), "{lost}");
        assert_eq!(std::fs::read(&to).unwrap(), b"0123");
        let down = web("https://down/", None).unwrap().fetch(sha, 10, &to, &mut |_| {}).unwrap_err();
        assert!(down.contains("cannot reach https://down/"), "{down}");
        web("https://up/", None).unwrap().fetch(sha, 10, &to, &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"0123456789");
        set_transport(None);
        std::fs::remove_file(&to).unwrap();
    }

    #[test]
    fn byte_noise_never_panics() {
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let list = br#"{"format":"oscairn.repository-revocations","version":1,"keys":[],"versions":[{"id":"a","version":"1","reason":"r","date":"2026-01-01"}],"builds":[]}"#;
        let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff, 1, 5, 0, 0xfa, 0xff];
        gz.extend_from_slice(b"hello");
        gz.extend_from_slice(&crc32(b"hello").to_le_bytes());
        gz.extend_from_slice(&5u32.to_le_bytes());
        assert_eq!(gunzip(&gz, 5).unwrap(), b"hello");
        for _ in 0..20000 {
            for seed in [list.as_slice(), gz.as_slice()] {
                let mut t = seed.to_vec();
                for _ in 0..1 + next() % 4 {
                    let at = (next() % t.len() as u64) as usize;
                    t[at] = (next() & 255) as u8;
                }
                let _ = revocations(&t);
                let _ = pieces(&t);
                let _ = gunzip(&t, 1 << 20);
            }
        }
    }

    #[test]
    fn crc32_is_zlibs() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn older_orders_as_the_index_builder() {
        assert!(older("1.2", "1.10"));
        assert!(older("1.0", "1.0.1"));
        assert!(!older("1.0.0", "1"));
        assert!(older("1.0-beta", "1.0-rc"));
        assert!(!older("1.a", "1.1") && older("1.1", "1.a"));
        assert!(!older("007", "7") && !older("7", "007"));
    }
}

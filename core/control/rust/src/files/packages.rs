// SPDX-License-Identifier: AGPL-3.0-or-later
//! The file half of packages.cpp, function by function: repositories.json (the serials seen, the
//! repositories the user added, which are on), a repository's address and key as they come in, the
//! revocation lists kept beside each repository's index, withdrawals, and the list of repositories
//! this device knows, each named apart.

use super::repository::{self, sha256_hex, Index, Revocations};
use super::{data_home, write_atomically};
use crate::json::{self, quote, Value};
use oscairn_package::signing::key_id;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// A repository this device knows: its address (a folder, or https://), name, root key, and where
/// it comes from ("official", "device" or "user").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Repository {
    pub address: String,
    pub name: String,
    pub key: String,
    pub origin: String,
    pub enabled: bool,
}

/// Why a release is withdrawn, by which repository's list; an empty reason when it is not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Withdrawal {
    pub repository: String,
    pub reason: String,
    pub date: String,
}

/// repositories.json: the highest serial seen of each repository, by its root key and the ID its
/// root gives; version 1's serials by ID alone (`unkeyed`); the repositories the user added; and
/// which are on or off, by address.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub seen: BTreeMap<String, BTreeMap<String, u64>>,
    pub unkeyed: BTreeMap<String, u64>,
    pub added: Vec<Repository>,
    pub enabled: BTreeMap<String, bool>,
}

// repositories.json: written by job threads (serials seen) and the control thread (the list).
static KNOWN: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> MutexGuard<'static, ()> {
    KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn known_file() -> Result<PathBuf, String> {
    Ok(data_home()?.join("repositories.json"))
}

/// Each repository's index and revocation list, read last, in a folder per root key.
fn kept() -> Result<PathBuf, String> {
    Ok(data_home()?.join("Repositories"))
}

fn str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// std::stoull on a JSON number's text: the leading digits, a minus sign negating them modulo
/// 2^64; none on overflow or with no digits.
fn stoull(n: &str) -> Option<u64> {
    let (negative, digits) = match n.as_bytes().first() {
        Some(b'-') => (true, n.get(1..).unwrap_or("")),
        Some(b'+') => (false, n.get(1..).unwrap_or("")),
        _ => (false, n),
    };
    let digits: Vec<u8> = digits.bytes().take_while(u8::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for d in digits {
        value = value.checked_mul(10)?.checked_add(u64::from(d - b'0'))?;
    }
    Some(if negative { value.wrapping_neg() } else { value })
}

fn serial(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => stoull(n),
        _ => None,
    }
}

fn members(v: Option<&Value>) -> &[(String, Value)] {
    match v {
        Some(Value::Object(m)) => m,
        _ => &[],
    }
}

fn elements(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// A file of ours read whole: none when it is not a regular file, is over `limit`, or is not JSON
/// within `depth` (then the file counts as empty).
fn read_small(file: &Path, limit: u64, depth: usize) -> Option<Value> {
    let meta = std::fs::metadata(file).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let bytes = std::fs::read(file).unwrap_or_default();
    if json::preflight(&bytes, depth).is_some() {
        return None;
    }
    json::parse(&bytes)
}

/// files::maxAdded: the repositories a user may add, and repositories.json's that are read.
pub const MAX_ADDED: usize = 256;

/// repositories.json as it is; nothing known when it is missing, too large or damaged.
pub fn read_known() -> Result<Known, String> {
    let mut out = Known::default();
    let Some(doc) = read_small(&known_file()?, 1024 * 1024, 4) else { return Ok(out) };
    for (name, value) in members(doc.member("seen")) {
        if let Value::Object(ids) = value {
            for (id, v) in ids {
                if let Some(n) = serial(v) {
                    out.seen.entry(name.clone()).or_default().insert(id.clone(), n);
                }
            }
        } else if let Some(n) = serial(value) {
            out.unkeyed.insert(name.clone(), n);
        }
    }
    for a in elements(doc.member("added")) {
        let r = Repository { address: str(a.member("address")), name: str(a.member("name")), key: str(a.member("key")), origin: "user".into(), enabled: true };
        // As addRepository takes them: a name of at most 256 bytes, and at most MAX_ADDED (listed's work stays bounded).
        if !r.address.is_empty() && !key_id(&r.key).is_empty() && r.name.len() <= 256 {
            out.added.push(r);
        }
        if out.added.len() == MAX_ADDED {
            break;
        }
    }
    for (address, v) in members(doc.member("enabled")) {
        if let Value::Bool(on) = v {
            out.enabled.insert(address.clone(), *on);
        }
    }
    Ok(out)
}

/// repositories.json written whole, as version 2.
pub fn write_known(k: &Known) -> Result<(), String> {
    let mut out = String::from("{\"format\":\"oscairn.repositories\",\"version\":2,\"seen\":{");
    let mut first = true;
    for (key, ids) in &k.seen {
        out += &format!("{}{}:{{", if first { "" } else { "," }, quote(key));
        first = false;
        let one: Vec<String> = ids.iter().map(|(id, n)| format!("{}:{n}", quote(id))).collect();
        out += &one.join(",");
        out.push('}');
    }
    for (id, n) in &k.unkeyed {
        out += &format!("{}{}:{n}", if first { "" } else { "," }, quote(id));
        first = false;
    }
    out += "},\"added\":[";
    let added: Vec<String> =
        k.added.iter().map(|r| format!("{{\"address\":{},\"name\":{},\"key\":{}}}", quote(&r.address), quote(&r.name), quote(&r.key))).collect();
    out += &added.join(",");
    out += "],\"enabled\":{";
    let enabled: Vec<String> = k.enabled.iter().map(|(a, on)| format!("{}:{on}", quote(a))).collect();
    out += &enabled.join(",");
    out += "}}\n";
    write_atomically(&known_file()?, &out)
}

/// Refuses a root older than one seen from this root key under this repository ID, and remembers
/// this one. Serials kept by ID alone (version 1) are first given to every key trusted for
/// repositories, and the indexes kept by ID alone go.
pub fn see(root_key: &str, repository: &str, serial: u64, trusted: &[String]) -> Result<(), String> {
    let _lock = lock();
    let mut known = read_known()?;
    if !known.unkeyed.is_empty() {
        for (id, n) in std::mem::take(&mut known.unkeyed) {
            for key in trusted {
                let s = known.seen.entry(key.clone()).or_default().entry(id.clone()).or_insert(0);
                *s = (*s).max(n);
            }
        }
        let old: Vec<PathBuf> = std::fs::read_dir(kept()?).into_iter().flatten().map_while(Result::ok).map(|e| e.path()).filter(|p| p.is_file()).collect();
        for f in old {
            let _ = std::fs::remove_file(f);
        }
    }
    let seen = known.seen.entry(root_key.to_owned()).or_default();
    if let Some(&had) = seen.get(repository) {
        if serial < had {
            return Err(format!(
                "not a usable repository: its index (serial {serial}) is older than one this device has seen ({had}); a mirror may be out of date or replaying an old index"
            ));
        }
    }
    seen.insert(repository.to_owned(), serial);
    write_known(&known)
}

/// Oscairn's own repository: known to every device, its root key trusted for repositories only.
pub fn official() -> Repository {
    Repository {
        address: "https://packages.oscairn.org".into(),
        name: "Oscairn".into(),
        key: "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841".into(),
        origin: "official".into(),
        enabled: true,
    }
}

pub fn web(a: &str) -> bool {
    a.starts_with("https://") || a.starts_with("http://")
}

/// An address as it is kept: a web address without '/' at its end.
pub fn address_of(a: &str) -> String {
    if web(a) {
        a.trim_end_matches('/').to_owned()
    } else {
        a.to_owned()
    }
}

/// A repository's address, root key and name, checked as they come in; the name defaults to its fingerprint.
pub fn checked(input: &Repository, origin: &str) -> Result<Repository, String> {
    let mut r = Repository { address: address_of(&input.address), name: input.name.clone(), key: input.key.clone(), origin: origin.into(), enabled: true };
    let a = &r.address;
    let bad_place = if web(a) { a.find("://").map_or(0, |at| at + 3) >= a.len() } else { !Path::new(a).is_absolute() };
    if a.is_empty() || a.len() > 4096 || a.bytes().any(|c| c < 0x20) || bad_place {
        return Err("a repository's address is its https:// (or http://) address, or a folder's full path".into());
    }
    if key_id(&r.key).is_empty() {
        return Err("a repository's root key is 64 lowercase hex digits".into());
    }
    if r.name.len() > 256 {
        return Err("a repository's name is at most 256 bytes".into());
    }
    if r.name.is_empty() {
        r.name = format!("Repository {}", key_id(&r.key));
    }
    Ok(r)
}

/// The repository this device knows a source as: by its address, else, for a folder (a copy on a
/// drive), by its verified root key.
pub fn known_as<'a>(known: &'a [Repository], source: &str, root_key: &str) -> Option<&'a Repository> {
    let at = address_of(source);
    known.iter().find(|r| r.address == at).or_else(|| known.iter().find(|r| !web(source) && !root_key.is_empty() && r.key == root_key))
}

/// The only root keys a source may have: a known repository's address, the key recorded for it;
/// the snapshot that comes with the app, a shipped repository's; anything else, any key trusted
/// for repositories (none listed here).
pub fn recorded_keys(known: &[Repository], ships: &[Repository], source: &str, snapshot: &Path) -> Vec<String> {
    let at = address_of(source);
    if let Some(r) = known.iter().find(|r| r.address == at) {
        return vec![r.key.clone()];
    }
    if !snapshot.as_os_str().is_empty() && source == snapshot.to_string_lossy() {
        return ships.iter().map(|s| s.key.clone()).collect();
    }
    Vec::new()
}

/// A repository's revocation list as last read, kept as Repositories/<root key>/<repository>.revocations.json.
pub fn keep_revocations(index: &Index) -> Result<(), String> {
    if !repository::plain_id(&index.repository) {
        return Ok(());
    }
    let _lock = lock();
    let folder = kept()?.join(&index.root_key);
    let _ = std::fs::create_dir_all(&folder);
    super::write_atomically_bytes(&folder.join(format!("{}.revocations.json", index.repository)), &index.revocations_json)
}

/// The lists last read from repositories with this root key, one per repository ID its roots gave;
/// one that no longer reads is left out.
pub fn kept_revocations(root_key: &str) -> Result<Vec<Revocations>, String> {
    if key_id(root_key).is_empty() {
        return Ok(Vec::new()); // a path from a key: 64 hex digits only
    }
    let _lock = lock();
    Ok(repository::kept_revocations(&kept()?.join(root_key)))
}

/// The mirrors tried for a repository, the first its root names.
const MAX_MIRRORS: usize = 8;

/// Repositories/<root key>/<SHA-256 of the address>.mirrors.json: by the address, so they are known while it is down.
fn mirrors_file(r: &Repository) -> Result<PathBuf, String> {
    Ok(kept()?.join(&r.key).join(format!("{}.mirrors.json", sha256_hex(r.address.as_bytes()))))
}

/// The mirrors the last root read from a repository named (RFC 0031, "Mirrors").
pub fn keep_mirrors(r: &Repository, mirrors: &[String]) -> Result<(), String> {
    let list: Vec<String> = mirrors.iter().filter(|m| web(m)).take(MAX_MIRRORS).map(|m| quote(m)).collect();
    let file = mirrors_file(r)?;
    let _lock = lock();
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    write_atomically(&file, &format!("[{}]\n", list.join(",")))
}

pub fn kept_mirrors(r: &Repository) -> Result<Vec<String>, String> {
    let file = mirrors_file(r)?;
    let _lock = lock();
    let doc = read_small(&file, 1024 * 1024, 4);
    Ok(elements(doc.as_ref()).iter().map(|v| str(Some(v))).filter(|m| web(m)).take(MAX_MIRRORS).collect())
}

/// The revocation lists that apply to a release: those of the repository it is from (`own`, by this
/// device's name for it), for its version, a key that signed it or a build in it; and the official
/// repository's, for a key or a build.
#[derive(Clone, Debug, Default)]
pub struct Lists {
    pub own: Vec<Revocations>,
    pub official: Vec<Revocations>,
    pub own_name: String,
    pub official_name: String,
}

/// Why a release is withdrawn by them, or an empty reason: signers are key IDs, builds digests.
pub fn withdrawal(l: &Lists, id: &str, version: &str, signers: &[String], builds: &[String]) -> Withdrawal {
    let by = |lists: &[Revocations], name: &str, versions: bool| -> Option<Withdrawal> {
        let w = |r: &repository::Revoked| Withdrawal { repository: name.to_owned(), reason: r.reason.clone(), date: r.date.clone() };
        for r in lists {
            if versions {
                if let Some(v) = r.versions.iter().find(|v| v.id == id && v.version == version) {
                    return Some(w(v));
                }
            }
            if let Some(k) = r.keys.iter().find(|k| signers.contains(&key_id(&k.key))) {
                return Some(w(k));
            }
            if let Some(b) = r.builds.iter().find(|b| builds.contains(&b.sha256)) {
                return Some(w(b));
            }
        }
        None
    };
    by(&l.own, &l.own_name, true).or_else(|| by(&l.official, &l.official_name, false)).unwrap_or_default()
}

pub fn withdrawn_saying(id: &str, version: &str, w: &Withdrawal) -> String {
    format!("{id} {version} was withdrawn by {}: {}", w.repository, w.reason)
}

/// The repositories this device knows: those it ships (`shipped`, the official one first), then the
/// user's, each on or off as recorded; one named like an earlier one is told apart by its key, or
/// by its address where the key is the same.
pub fn listed(mut out: Vec<Repository>, hide_official: bool) -> Result<Vec<Repository>, String> {
    let known = {
        let _lock = lock();
        read_known()?
    };
    if let Some(first) = out.first_mut() {
        first.enabled = !hide_official;
    }
    let mut addresses: HashSet<String> = out.iter().map(|r| r.address.clone()).collect();
    out.extend(known.added.into_iter().filter(|r| addresses.insert(r.address.clone()))); // an address listed already is left out
    for r in &mut out {
        if let Some(&on) = known.enabled.get(&r.address) {
            r.enabled = on;
        }
    }
    // C's isspace and tolower: ASCII only, \v included.
    let plain =
        |s: &str| -> Vec<u8> { s.bytes().filter(|c| !matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')).map(|c| c.to_ascii_lowercase()).collect() };
    // Again while the new name reads like an earlier one's. Each name looked up, not compared with every earlier one;
    // names are at most 256 bytes, so a name grows only until it is longer than every other.
    let mut first: HashMap<Vec<u8>, usize> = HashMap::new(); // the first repository by each name as it reads
    for i in 0..out.len() {
        let Some(mut b) = out.get(i).cloned() else { break };
        while let Some(a) = first.get(&plain(&b.name)).and_then(|&j| out.get(j)) {
            let tell = if a.key == b.key { b.address.clone() } else { format!("key {}", key_id(&b.key)) };
            b.name += &format!(" ({tell})");
        }
        first.insert(plain(&b.name), i);
        if let Some(x) = out.get_mut(i) {
            x.name = b.name;
        }
    }
    Ok(out)
}

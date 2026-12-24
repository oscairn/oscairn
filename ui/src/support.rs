// SPDX-License-Identifier: AGPL-3.0-or-later
//! The support file (docs/rfcs/0038-diagnostics-backup-and-reset.md): what a person sends when something went wrong, in
//! parts they turn on or off and read before anything is written. Nothing here sends it anywhere.
//!
//! What goes in is only what is named here, never a folder as it is: `Keys/` is not read at all. All of it is text, with the
//! user's home folder written `~` and any password in an address left out. A zip, its files stored as they are, with
//! `support.json` naming each part and file.
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    System,
    Logs,
    Plugins,
    Resources,
    Packages,
    Performance,
}
impl Part {
    pub const ALL: [Part; 6] = [Part::System, Part::Logs, Part::Plugins, Part::Resources, Part::Packages, Part::Performance];
    pub fn title(self) -> &'static str {
        match self {
            Part::System => "System",
            Part::Logs => "Logs",
            Part::Plugins => "The open Performance's plugins",
            Part::Resources => "Resources",
            Part::Packages => "Installed packages",
            Part::Performance => "The open Performance itself",
        }
    }
    pub fn says(self) -> &'static str {
        match self {
            Part::System => "Oscairn's version, the system and its kernel, the device profile, how long it has run, and storage by kind.",
            Part::Logs => "What Oscairn's programs and the plugins wrote, now and in the last starts. Lines may name Performances, Sounds and devices.",
            Part::Plugins => "Each plugin's format, ID and version, and the package it came from. Not the Performance.",
            Part::Resources => "The load, memory and failures now, the blocks each plugin missed, and what this device was measured to manage.",
            Part::Packages => "IDs, versions and where they came from.",
            Part::Performance => "Its document, as last saved in the library, so a developer can try it. No samples. Off unless you turn it on.",
        }
    }
    /// All of it but the user's own work.
    pub fn at_first(self) -> bool {
        self != Part::Performance
    }
}

/// A file of the support file, whole, as it is read on the screen and written.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub part: Part,
    pub name: String,
    pub text: String,
}

/// Where the parts are read, and what the engine said (null where it was not reached).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sources {
    pub rings: PathBuf,
    pub data: Option<PathBuf>,
    pub profile: String,
    pub engine: String,
    pub storage: Value,
    pub status: Value,
    pub installed: Value,
    pub graph: Value,
    pub performance: Value,
}

/// A log's or a document's most: the newest part of a longer log.
const MOST: u64 = 2 << 20;

/// The last `MOST` bytes of a regular file (a link is not followed). None: not there.
fn text(file: &Path) -> Option<String> {
    let kind = std::fs::symlink_metadata(file).ok().filter(|m| m.is_file())?;
    let mut f = std::fs::File::open(file).ok()?;
    f.seek(SeekFrom::Start(kind.len().saturating_sub(MOST))).ok()?;
    let mut bytes = Vec::new();
    f.take(MOST).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The user's folder as `~`, and an address's user name and password left out.
fn clean(text: &str) -> String {
    static LOGIN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"://[^/\s"'@]*@"#).unwrap());
    LOGIN.replace_all(&oscairn_log::private(text), "://").into_owned()
}
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default() + "\n"
}
/// Only `keys` of each of `list`.
fn only(list: &Value, keys: &[&str]) -> Vec<Value> {
    list.as_array().into_iter().flatten().map(|x| keys.iter().map(|k| (k.to_string(), x[*k].clone())).collect::<serde_json::Map<_, _>>().into()).collect()
}

/// What the kernel calls itself.
pub fn system() -> String {
    #[cfg(unix)]
    {
        // SAFETY: our buffer; uname ends every field with a zero.
        let (ok, u) = unsafe {
            let mut u: libc::utsname = std::mem::zeroed();
            (libc::uname(&mut u) == 0, u)
        };
        let field = |f: &[libc::c_char]| f.iter().take_while(|c| **c != 0).map(|c| char::from(c.to_ne_bytes()[0])).collect::<String>();
        if ok {
            return format!("{} {} {}", field(&u.sysname), field(&u.release), field(&u.machine));
        }
    }
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The data folder's use by kind, the largest first. Walks it all: not on the UI thread.
pub fn storage(data: &Path) -> Vec<(&'static str, u64)> {
    let mut kinds: Vec<(&'static str, u64)> = Vec::new();
    for e in std::fs::read_dir(data).into_iter().flatten().flatten() {
        let kind = match e.file_name().to_string_lossy().as_ref() {
            "assets" => "Samples",
            "library" | "Performances" | "Sounds" | "Setlists" => "Library",
            "Plugins" | "Libraries" | "Repositories" => "Packages",
            "Apps" | "AppData" => "Apps and their data",
            "recordings" => "Recordings",
            "Logs" => "Logs",
            _ => "Other",
        };
        let bytes = match e.metadata() {
            Ok(m) if m.is_dir() => oscairn_log::files(&e.path()).iter().map(|f| f.1).sum(),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        };
        match kinds.iter_mut().find(|k| k.0 == kind) {
            Some(k) => k.1 += bytes,
            None => kinds.push((kind, bytes)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1));
    kinds
}

/// Blocks a plugin missed in one minute.
#[derive(Clone, Debug, PartialEq)]
pub struct Miss {
    /// Minutes since this start.
    pub minute: u64,
    pub plugin: String,
    pub blocks: u64,
}
/// The last day's, of this start, by minute and plugin, the newest first.
pub fn misses(problems: &[oscairn_log::Problem], now: f64) -> Vec<Miss> {
    let mut all = std::collections::BTreeMap::<(u64, &str), u64>::new();
    for p in problems.iter().filter(|p| p.earlier.is_none() && now - p.line.time < 86400.) {
        if let Some((plugin, blocks)) = oscairn_log::missed(&p.line) {
            let minute = all.entry(((p.line.time / 60.) as u64, plugin)).or_default();
            *minute = minute.saturating_add(blocks);
        }
    }
    all.into_iter().rev().map(|((minute, plugin), blocks)| Miss { minute, plugin: plugin.into(), blocks }).collect()
}

/// Every part that there is, read and made safe to show. Not on the UI thread.
pub fn collect(s: &Sources) -> Vec<File> {
    let mut all = Vec::new();
    let mut add = |part, name: String, text: &str| all.push(File { part, name, text: clean(text) });
    let logs = s.data.as_ref().map(|d| d.join("Logs"));
    let kinds = s.data.as_deref().map(storage).unwrap_or_default();
    let system = json!({
        "oscairn": crate::logs::RELEASE,
        "engine": s.engine,
        "system": system(),
        "profile": s.profile,
        "boot": oscairn_log::boot(),
        "uptimeSeconds": oscairn_log::now() as u64,
        "storage": s.storage,
        "storageByKind": kinds.iter().map(|(k, b)| (k.to_string(), json!(b))).collect::<serde_json::Map<_, _>>(),
    });
    add(Part::System, "system.json".into(), &pretty(&system));

    // The names of rings and boots are Oscairn's own; anything else found there is not one of them.
    let plain = |n: &str| !n.is_empty() && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
    for source in oscairn_log::sources(&s.rings).iter().filter(|n| plain(n)) {
        let ring: String = ["log.1", "log"].iter().filter_map(|e| text(&s.rings.join(format!("{source}.{e}")))).collect();
        add(Part::Logs, format!("logs/now/{source}.log"), &ring);
    }
    if let Some(logs) = &logs {
        for name in ["system.log.1", "system.log"] {
            if let Some(t) = text(&logs.join(name)) {
                add(Part::Logs, format!("logs/{name}"), &t);
            }
        }
        let boots = logs.join("boots");
        let mut tails: Vec<PathBuf> = oscairn_log::files(&boots).into_iter().map(|f| f.0).collect();
        tails.sort();
        for file in tails {
            let Some(name) = file.strip_prefix(&boots).ok().and_then(Path::to_str).map(|n| n.replace('\\', "/")) else { continue };
            if let (Some((boot, log)), Some(t)) = (name.split_once('/').filter(|(b, l)| plain(b) && plain(l) && l.ends_with(".log")), text(&file)) {
                add(Part::Logs, format!("logs/boots/{boot}/{log}"), &t);
            }
        }
    }

    let packages = &s.installed["packages"];
    if let Some(nodes) = s.graph["nodes"].as_array() {
        let plugins: Vec<Value> = nodes
            .iter()
            .map(|n| {
                let p = &n["plugin"];
                let of = |x: &&Value| x["id"] == p["id"] && x["version"] == p["version"];
                let package = packages.as_array().into_iter().flatten().find(of).unwrap_or(&Value::Null);
                let format = Path::new(p["path"].as_str().unwrap_or("")).extension().and_then(|e| e.to_str()).unwrap_or("");
                json!({"id": p["id"], "name": p["name"], "version": p["version"], "format": format, "on": n["enabled"], "packageSha256": package["sha256"], "signers": package["signers"]})
            })
            .collect();
        add(Part::Plugins, "plugins.json".into(), &pretty(&json!(plugins)));
    }

    if s.status.is_object() {
        add(Part::Resources, "resources/status.json".into(), &pretty(&s.status));
    }
    let problems = logs.as_ref().map(|l| oscairn_log::problems(&s.rings, l)).unwrap_or_default();
    let missed: Vec<Value> = misses(&problems, oscairn_log::now()).iter().map(|m| json!({"minute": m.minute, "plugin": m.plugin, "blocks": m.blocks})).collect();
    add(Part::Resources, "resources/misses.json".into(), &pretty(&json!(missed)));
    if let Some(t) = s.data.as_ref().and_then(|d| text(&d.join("measurements.json"))) {
        add(Part::Resources, "resources/measurements.json".into(), &t);
    }

    if packages.is_array() {
        add(Part::Packages, "packages.json".into(), &pretty(&json!(only(packages, &["id", "name", "version", "kind", "repository", "sha256", "signers"]))));
    }
    if let Some(t) = document(s) {
        add(Part::Performance, "performance.json".into(), &t);
    }
    all
}

/// The open Performance's document as the library has it: asking the engine for one as it plays now would count as a save.
fn document(s: &Sources) -> Option<String> {
    let id = s.performance["id"].as_str().filter(|i| !i.is_empty())?;
    let folder = s.data.as_ref()?.join("Performances");
    std::fs::read_dir(folder).ok()?.flatten().find_map(|e| {
        let t = text(&e.path().join("performance.json"))?;
        let doc: Value = serde_json::from_str(&t).ok()?;
        (doc["info"]["id"].as_str() == Some(id)).then_some(t)
    })
}

/// `support.json` and the files, as one zip.
pub fn archive(files: &[File]) -> Vec<u8> {
    let parts: Vec<Value> = Part::ALL
        .iter()
        .map(|p| (p, files.iter().filter(|f| f.part == *p).map(|f| json!({"name": f.name, "bytes": f.text.len()})).collect::<Vec<_>>()))
        .filter(|(_, f)| !f.is_empty())
        .map(|(p, f)| json!({"part": p.title(), "files": f}))
        .collect();
    let made = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let list = pretty(&json!({"format": "oscairn.support", "version": 1, "oscairn": crate::logs::RELEASE, "boot": oscairn_log::boot(), "made": made, "parts": parts}));
    let all = std::iter::once(("support.json", list.as_str())).chain(files.iter().map(|f| (f.name.as_str(), f.text.as_str())));
    zip(&all.collect::<Vec<_>>())
}

pub fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, b| (0..8).fold(crc ^ u32::from(*b), |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())))
}
/// A zip of `files`, stored, with UTF-8 names and no times.
/// shortcut: 32-bit sizes and 65535 files; the parts are held far below both (MOST, the logs' own limits).
fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, text) in files {
        let mut head = Vec::new();
        for v in [20u16, 0x0800, 0, 0, 0x0021] {
            head.extend(v.to_le_bytes()); // version 2.0, UTF-8, stored, midnight, January 1, 1980
        }
        for v in [crc32(text.as_bytes()), text.len() as u32, text.len() as u32] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0; 2]); // no extra field
        central.extend(b"PK\x01\x02\x14\x00");
        central.extend(&head);
        central.extend([0; 10]); // no comment, disk 0, no attributes
        central.extend((out.len() as u32).to_le_bytes());
        central.extend(name.as_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(head);
        out.extend(name.as_bytes());
        out.extend(text.as_bytes());
    }
    let (at, count) = (out.len() as u32, files.len() as u16);
    out.extend(&central);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0; 2]);
    out
}

/// What the file is called, without its extension.
pub fn name(profile: &str) -> String {
    let profile: String = profile.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(40).collect();
    format!("oscairn-support-{}-{}", if profile.is_empty() { "desktop" } else { &profile }, oscairn_log::boot())
}

/// Writes it whole or not at all, on the drive before it says so (a drive is pulled out right after). Not on the UI thread.
pub fn write(file: &Path, bytes: &[u8], replace: bool) -> std::io::Result<()> {
    if !replace && std::fs::symlink_metadata(file).is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    let mut part = file.as_os_str().to_owned();
    part.push(format!(".{}.tmp", std::process::id()));
    let part = PathBuf::from(part);
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&part).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    written.and_then(|()| std::fs::rename(&part, file)).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

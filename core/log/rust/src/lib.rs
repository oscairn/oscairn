// SPDX-License-Identifier: AGPL-3.0-or-later
//! The logs of Oscairn's processes (docs/rfcs/0038-diagnostics-backup-and-reset.md, "Logging").
//!
//! Whoever starts a process reads its output from a pipe (`Capture`) and writes it, a line at a time, to that source's ring:
//! `<source>.log` in a folder in RAM, moved to `<source>.log.1` when it holds half the ring's size, so a ring never takes
//! more than its size and any tool reads it. The line:
//!
//!   +12345.678 W engine[812]: plugin com.example.organ missed 3 blocks
//!
//! is seconds since boot (monotonic), a level (E, W, I, D), the source and its process, then the text. A process gives a line
//! a level by starting it with `<3>` (error), `<4>` (warning), `<6>` or `<7>` (debug), as sd-daemon(3) has it; without one it
//! is I, or E for the last words of a Rust panic or a C++ abort.
//!
//! Warnings and errors also go to the ring `problems`, and to `pending.log`, which one process (`Keeper`) appends to
//! `system.log` on the disk at most once a minute, or within seconds of an error of Oscairn's own.
//!
//! Every write takes the folder's lock file, so several processes may write one ring. Never called on an audio thread.
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A ring's size: the engine's and the shell's, and each worker's.
pub const RING: u64 = 256 << 10;
pub const WORKER_RING: u64 = 64 << 10;
/// Every ring together, the oldest let go first.
const RAM: u64 = 4 << 20;
/// Lines a second a source may write; the rest are dropped, and how many is said.
const RATE: u32 = 200;
/// Warnings and errors a minute that go to the ring all sources share: Oscairn's own processes, and a plugin's worker, which
/// must not push the others' out.
const PROBLEMS: u32 = 120;
const WORKER_PROBLEMS: u32 = 10;
/// A line's text, in bytes.
const LINE: usize = 1000;
/// What may be written to the disk in a minute: under 1 MiB an hour at the very worst.
const A_MINUTE: u64 = 16 << 10;
const SYSTEM_LOG: u64 = 1 << 20;
/// The `Logs` folder on the disk, the oldest file out first.
const LOGS: u64 = 8 << 20;
const TAIL: u64 = 64 << 10;
/// The tails kept of one boot, together, and how many boots.
const TAILS: u64 = 512 << 10;
const BOOTS: usize = 3;

/// Where the rings are, for the processes a supervisor starts.
pub const FOLDER: &str = "OSCAIRN_LOG_DIR";
/// The folder `OSCAIRN_LOG_DIR` names: this process's supervisor keeps its output, and it keeps its own children's.
pub fn folder() -> Option<PathBuf> {
    std::env::var_os(FOLDER).filter(|d| !d.is_empty()).map(PathBuf::from)
}

// ---- time and boot ----

#[cfg(unix)]
pub fn now() -> f64 {
    use std::ffi::{c_int, c_long};
    extern "C" {
        fn clock_gettime(clock: c_int, time: *mut [c_long; 2]) -> c_int;
    }
    const CLOCK_MONOTONIC: c_int = if cfg!(target_os = "macos") { 6 } else { 1 };
    let mut t = [0; 2];
    // SAFETY: our timespec: two longs on every 64-bit system Oscairn runs on.
    unsafe { clock_gettime(CLOCK_MONOTONIC, &mut t) };
    let [s, ns] = t;
    s as f64 + ns as f64 * 1e-9
}
#[cfg(windows)]
pub fn now() -> f64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    // SAFETY: no arguments.
    unsafe { GetTickCount64() as f64 / 1e3 }
}

/// The system's own ID of this boot; none where it has none (Windows).
fn system_boot() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, c_int, c_void};
        extern "C" {
            fn sysctlbyname(name: *const c_char, old: *mut c_void, size: *mut usize, new: *mut c_void, length: usize) -> c_int;
        }
        let mut id = [0u8; 64];
        let mut size = id.len();
        // SAFETY: our buffer and its size.
        if unsafe { sysctlbyname(c"kern.bootsessionuuid".as_ptr(), id.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
            return None;
        }
        Some(id.iter().take_while(|b| **b != 0).map(|b| *b as char).collect())
    }
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}
/// The ID of this boot: twelve hexadecimal digits. Without the system's, when the boot was, to ten minutes.
/// shortcut: on Windows a clock set by more than that during a boot makes it look like another; ask the kernel's boot
/// identifier (NtQuerySystemInformation) if that is ever seen.
pub fn boot() -> String {
    let id = system_boot().unwrap_or_else(|| {
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        format!("{:012x}", ((wall - now()) / 600.0).round().max(0.0) as u64)
    });
    let id: String = id.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    id.to_ascii_lowercase()
}

// ---- lines ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
    Info,
    Debug,
}
impl Level {
    fn letter(self) -> char {
        match self {
            Level::Error => 'E',
            Level::Warning => 'W',
            Level::Info => 'I',
            Level::Debug => 'D',
        }
    }
    pub fn problem(self) -> bool {
        matches!(self, Level::Error | Level::Warning)
    }
    /// A line's level, and the line without its mark.
    fn of(line: &str) -> (Level, &str) {
        let mut c = line.chars();
        if let (Some('<'), Some(n @ '0'..='7'), Some('>')) = (c.next(), c.next(), c.next()) {
            let level = match n {
                '0'..='3' => Level::Error,
                '4' => Level::Warning,
                '7' => Level::Debug,
                _ => Level::Info,
            };
            return (level, c.as_str());
        }
        let died = (line.starts_with("thread '") && line.contains("panicked at")) || line.starts_with("libc++abi:") || line.starts_with("terminate called");
        (if died { Level::Error } else { Level::Info }, line)
    }
}

/// A line of a ring or of system.log, read back.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Seconds since its boot.
    pub time: f64,
    pub level: Level,
    /// "engine", "shell", "worker-ID".
    pub source: String,
    pub text: String,
}
impl Line {
    /// None for a line of another kind (a header, one cut short).
    pub fn parse(line: &str) -> Option<Line> {
        let (time, rest) = line.strip_prefix('+')?.split_once(' ')?;
        let (level, rest) = rest.split_once(' ')?;
        let level = match level {
            "E" => Level::Error,
            "W" => Level::Warning,
            "I" => Level::Info,
            "D" => Level::Debug,
            _ => return None,
        };
        let (who, text) = rest.split_once(": ")?;
        let time = time.parse().ok().filter(|t: &f64| t.is_finite() && *t >= 0.0)?;
        Some(Line { time, level, source: who.split('[').next().unwrap_or(who).into(), text: text.into() })
    }
}

/// The user's home folder, however it may be written in a line.
fn homes() -> Vec<String> {
    let mut all = Vec::new();
    for home in ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).map(PathBuf::from) {
        for h in [Some(home.clone()), home.canonicalize().ok()].into_iter().flatten() {
            let h = h.to_string_lossy().trim_end_matches(['/', '\\']).to_string();
            if h.len() > 1 {
                all.extend([h.replace('\\', "\\\\"), h.replace('\\', "/"), h]); // as JSON writes it, too
            }
        }
    }
    all.sort_by_key(|h| std::cmp::Reverse(h.len()));
    all.dedup();
    all
}
/// `text` with every path under the user's home folder written `~/...`, as the folder names the user.
pub fn private(text: &str) -> String {
    static HOMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(homes);
    without(text, &HOMES)
}
fn without(text: &str, homes: &[String]) -> String {
    let mut text = text.to_string();
    for home in homes.iter().filter(|h| !h.is_empty()) {
        if !text.contains(home.as_str()) {
            continue;
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some((before, after)) = rest.split_once(home.as_str()) {
            out += before;
            // Another folder whose name only begins with it (/home/ann, /home/anna) is not it.
            out += if after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-') { home } else { "~" };
            rest = after;
        }
        out += rest;
        text = out;
    }
    text
}

// ---- files ----

fn path(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.log"))
}
fn older(file: &Path) -> PathBuf {
    file.with_extension("log.1")
}
fn size(file: &Path) -> u64 {
    std::fs::symlink_metadata(file).map_or(0, |m| m.len())
}
fn make(folder: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(folder)
}
/// The folder's lock, held until it is dropped. None after a tenth of a second: a process stopped with it must not hold up
/// the one whose output is read.
fn lock(folder: &Path) -> Option<File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(folder.join("lock")).ok()?;
    for _ in 0..100 {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
            Err(TryLockError::Error(_)) => return None,
        }
    }
    None
}
fn append(file: &Path, bytes: &[u8]) -> std::io::Result<File> {
    let mut f = OpenOptions::new().create(true).append(true).open(file)?;
    f.write_all(bytes)?;
    Ok(f)
}
/// A ring's next lines, under the folder's lock.
fn ring(folder: &Path, name: &str, whole: u64, bytes: &[u8]) -> std::io::Result<()> {
    let file = path(folder, name);
    let at = size(&file);
    let full = at + bytes.len() as u64 > whole / 2;
    if at != 0 && full {
        std::fs::rename(&file, older(&file))?;
    }
    if at == 0 || full {
        // Room for what comes.
        trim(folder, RAM.saturating_sub(whole), &["lock", "keeper", "debug", "problems.log", "pending.log"]);
    }
    append(&file, bytes).map(drop)
}
/// A ring's lines, the oldest first.
pub fn read(folder: &Path, name: &str) -> String {
    let file = path(folder, name);
    [older(&file), file].iter().filter_map(|f| std::fs::read(f).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).collect()
}
/// The rings there are, by name.
pub fn sources(folder: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".log").map(String::from))
        .filter(|n| n != "pending" && n != "problems")
        .collect();
    all.sort();
    all
}
/// Every regular file under `folder` (links are not followed), with its size and when it was last written.
pub fn files(folder: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut all = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(f) = folders.pop() {
        for e in std::fs::read_dir(f).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                folders.push(e.path());
            } else if m.is_file() {
                all.push((e.path(), m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)));
            }
        }
    }
    all
}
/// The oldest files under `folder` removed until the rest take at most `most` bytes; those named `keep` stay.
fn trim(folder: &Path, most: u64, keep: &[&str]) {
    let mut all = files(folder);
    all.sort_by_key(|f| f.2);
    let mut total: u64 = all.iter().map(|f| f.1).sum();
    for (file, bytes, _) in all {
        if total <= most {
            return;
        }
        if !keep.iter().any(|k| file.file_name().is_some_and(|n| n == *k)) && std::fs::remove_file(&file).is_ok() {
            total -= bytes;
        }
    }
}
fn tail(file: &Path, bytes: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if let Ok(mut f) = File::open(file) {
        let from = size(file).saturating_sub(bytes);
        if f.seek(SeekFrom::Start(from)).is_ok() {
            let _ = f.take(bytes).read_to_end(&mut out);
        }
    }
    out
}

// ---- capture ----

/// Debug lines are kept only while this file is in the rings' folder, which is in RAM: until the next boot.
fn debug_file(folder: &Path) -> PathBuf {
    folder.join("debug")
}
pub fn debug(folder: &Path) -> bool {
    debug_file(folder).exists()
}
pub fn set_debug(folder: &Path, on: bool) -> std::io::Result<()> {
    if on {
        make(folder)?;
        return File::create(debug_file(folder)).map(drop);
    }
    match std::fs::remove_file(debug_file(folder)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// How a source is called, asked for each time: it changes once a worker is given its plugin.
pub type Name = Box<dyn Fn() -> String + Send>;
/// A worker's, by the plugin it runs. An ID is a plugin's own text: what is no file name's is "_".
pub fn worker_name(plugin: &str) -> String {
    let id: String = plugin.chars().take(100).map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
    format!("worker-{id}")
}

/// One process's output, made lines of its ring.
pub struct Capture {
    folder: PathBuf,
    name: Name,
    pid: u32,
    /// The line begun; `cut` once it is longer than LINE, until its end.
    line: Vec<u8>,
    cut: bool,
    second: Instant,
    lines: u32,
    dropped: u64,
    minute: Instant,
    problems: u32,
}
impl Capture {
    pub fn new(folder: &Path, name: Name, pid: u32) -> Capture {
        let _ = make(folder);
        let now = Instant::now();
        Capture { folder: folder.into(), name, pid, line: Vec::new(), cut: false, second: now, lines: 0, dropped: 0, minute: now, problems: 0 }
    }
    fn name(&self) -> String {
        (self.name)()
    }
    /// What the process wrote next, in whatever pieces it came.
    pub fn take(&mut self, bytes: &[u8]) {
        let name = self.name();
        let (mut out, mut problems) = (String::new(), String::new());
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            let ended = piece.ends_with(b"\n");
            let text = piece.strip_suffix(b"\n").unwrap_or(piece);
            let room = LINE.saturating_sub(self.line.len());
            self.cut |= text.len() > room;
            self.line.extend(text.iter().take(room));
            if ended {
                self.end_line(&name, &mut out, &mut problems);
            }
        }
        self.write(&name, &out, &problems);
    }
    /// The process has ended: its last words, which may have no line's end.
    pub fn end(&mut self) {
        let name = self.name();
        let (mut out, mut problems) = (String::new(), String::new());
        if !self.line.is_empty() {
            self.end_line(&name, &mut out, &mut problems);
        }
        self.say_dropped(&name, &mut out);
        self.write(&name, &out, &problems);
    }
    /// shortcut: said with the source's next line or at its end, so not while a source that flooded is silent; give the
    /// capture a timer if that is ever missed.
    fn say_dropped(&mut self, name: &str, out: &mut String) {
        if self.dropped != 0 {
            *out += &format!("+{:.3} I {name}[{}]: {} more lines in a second were dropped\n", now(), self.pid, self.dropped);
            self.dropped = 0;
        }
    }
    fn end_line(&mut self, name: &str, out: &mut String, problems: &mut String) {
        if self.second.elapsed() >= Duration::from_secs(1) {
            self.say_dropped(name, out);
            (self.second, self.lines) = (Instant::now(), 0);
        }
        self.lines += 1;
        if self.lines > RATE {
            self.dropped += 1;
        } else {
            let text = String::from_utf8_lossy(&self.line);
            let (level, text) = Level::of(&text);
            let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            if !text.trim().is_empty() && (level != Level::Debug || debug(&self.folder)) {
                let line =
                    format!("+{:.3} {} {name}[{}]: {}{}\n", now(), level.letter(), self.pid, private(text.trim_end()), if self.cut { "..." } else { "" });
                *out += &line;
                if self.minute.elapsed() >= Duration::from_secs(60) {
                    (self.minute, self.problems) = (Instant::now(), 0);
                }
                let most = if name.starts_with("worker") { WORKER_PROBLEMS } else { PROBLEMS };
                if level.problem() && self.problems < most {
                    self.problems += 1;
                    *problems += &line;
                }
            }
        }
        self.line.clear();
        self.cut = false;
    }
    /// Lines that cannot be written are lost, never waited for: the process whose output this is must not stall.
    fn write(&self, name: &str, out: &str, problems: &str) {
        if out.is_empty() {
            return;
        }
        let Some(_lock) = lock(&self.folder) else { return };
        let _ = ring(&self.folder, name, if name.starts_with("worker") { WORKER_RING } else { RING }, out.as_bytes());
        if !problems.is_empty() {
            let _ = ring(&self.folder, "problems", RING, problems.as_bytes());
            // As many as a minute may write to the disk; the rest are in the ring alone.
            let pending = path(&self.folder, "pending");
            let room = A_MINUTE.saturating_sub(size(&pending)) as usize;
            let mut fit = String::new();
            for line in problems.split_inclusive('\n') {
                if fit.len() + line.len() > room {
                    break;
                }
                fit += line;
            }
            if !fit.is_empty() {
                let _ = append(&pending, fit.as_bytes());
            }
        }
    }
    /// Reads `from` to its end; the source never waits longer than a write to RAM takes. `echo`: also to this process's stderr.
    pub fn run(mut self, mut from: impl Read, echo: bool) {
        let mut buffer = vec![0; 16 << 10];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let bytes = buffer.get(..n).unwrap_or_default();
                    if echo {
                        let _ = std::io::stderr().write_all(bytes);
                    }
                    self.take(bytes);
                    if n == buffer.len() {
                        std::thread::sleep(Duration::from_millis(1)); // a flood costs its own process time, not this one
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        self.end();
    }
}

/// A worker's output: its pipe's read end taken by a thread of its own, until the worker ends. That thread calls `started` first.
pub fn capture_worker(folder: &Path, name: Name, pid: u32, from: impl Read + Send + 'static, started: fn()) {
    let capture = Capture::new(folder, name, pid);
    // A small stack: the engine locks its memory (RFC 0025), stacks too.
    let _ = std::thread::Builder::new().name("oscairn-log".into()).stack_size(256 << 10).spawn(move || {
        started();
        capture.run(from, false)
    });
}

// ---- what is kept on the disk ----

/// Appends the pending warnings and errors to `Logs/system.log`, and keeps the rings' tails of the last boots. Every log
/// reader has one; the one that holds the folder's `keeper` lock writes.
pub struct Keeper {
    folder: PathBuf,
    logs: PathBuf,
    /// "boot 1a2b3c4d5e6f, Oscairn 0.2.0", which heads this boot's lines.
    boot: String,
    version: String,
    held: Option<File>,
    headed: bool,
    wrote: Option<Instant>,
    /// The minute the disk's share is counted over.
    minute: Option<(Instant, u64)>,
}
impl Keeper {
    /// `folder`: the rings'. `logs`: `Logs` in the data folder.
    pub fn new(folder: &Path, logs: &Path, version: &str) -> Keeper {
        Keeper { folder: folder.into(), logs: logs.into(), boot: boot(), version: version.into(), held: None, headed: false, wrote: None, minute: None }
    }
    /// Every second or so. The bytes written to the disk.
    pub fn tick(&mut self, now: Instant) -> u64 {
        if self.held.is_none() {
            let _ = make(&self.folder);
            self.held = OpenOptions::new().create(true).truncate(false).write(true).open(self.folder.join("keeper")).ok().filter(|f| f.try_lock().is_ok());
            if self.held.is_none() {
                return 0;
            }
        }
        let pending = path(&self.folder, "pending");
        let waiting = size(&pending);
        if waiting == 0 {
            return 0;
        }
        let since = self.wrote.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        if since < Duration::from_secs(60) {
            let spent = self.minute.filter(|m| now.saturating_duration_since(m.0) < Duration::from_secs(60)).map_or(0, |m| m.1);
            if since < Duration::from_secs(10) || spent + waiting > A_MINUTE || !urgent(&pending) {
                return 0;
            }
        }
        self.flush(now)
    }
    fn flush(&mut self, now: Instant) -> u64 {
        let pending = path(&self.folder, "pending");
        let Some(_lock) = lock(&self.folder) else { return 0 };
        let Ok(lines) = std::fs::read(&pending) else { return 0 };
        if lines.is_empty() {
            return 0;
        }
        let file = path(&self.logs, "system");
        let _ = make(&self.logs);
        if size(&file) + lines.len() as u64 > SYSTEM_LOG {
            let _ = std::fs::rename(&file, older(&file));
            self.headed = false;
            trim(&self.logs, LOGS, &["system.log"]);
        }
        let mut bytes = if self.headed { String::new() } else { format!("# boot {}, Oscairn {}\n", self.boot, self.version) }.into_bytes();
        bytes.extend(lines);
        // Tried again with the next tick when the disk refuses it: the lines stay pending.
        if append(&file, &bytes).and_then(|f| f.sync_data()).is_err() {
            return 0;
        }
        let _ = std::fs::remove_file(&pending);
        self.headed = true;
        self.wrote = Some(now);
        let n = bytes.len() as u64;
        self.minute = match self.minute {
            Some((from, spent)) if now.saturating_duration_since(from) < Duration::from_secs(60) => Some((from, spent + n)),
            _ => Some((now, n)),
        };
        n
    }
    /// The source this reader read has ended, however: what is pending goes to the disk now, and the rings' tails to
    /// `Logs/boots/<boot>/`, over this boot's earlier ones.
    pub fn end(&mut self) {
        self.tick(Instant::now());
        if self.held.is_some() {
            self.flush(Instant::now());
        }
        let boots = self.logs.join("boots");
        let to = boots.join(&self.boot);
        if make(&to).is_err() {
            return;
        }
        let mut left = TAILS;
        let mut names = sources(&self.folder);
        names.sort_by_key(|n| std::cmp::Reverse(std::fs::metadata(path(&self.folder, n)).and_then(|m| m.modified()).ok())); // the last to speak first
        for name in names {
            let file = path(&self.folder, &name);
            let mut kept = tail(&older(&file), TAIL.saturating_sub(size(&file)));
            kept.extend(tail(&file, TAIL));
            if kept.len() as u64 > left {
                break;
            }
            left -= kept.len() as u64;
            let _ = std::fs::write(path(&to, &name), kept);
        }
        let mut all: Vec<_> = std::fs::read_dir(&boots).into_iter().flatten().flatten().filter(|e| e.path() != to).collect();
        all.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
        for old in all.iter().skip(BOOTS - 1) {
            let _ = std::fs::remove_dir_all(old.path());
        }
        trim(&self.logs, LOGS, &["system.log"]);
    }
}
/// An error of Oscairn's own processes, not one a plugin wrote.
fn urgent(pending: &Path) -> bool {
    let text = std::fs::read(pending).unwrap_or_default();
    String::from_utf8_lossy(&text).lines().filter_map(Line::parse).any(|l| l.level == Level::Error && !l.source.starts_with("worker"))
}

/// The log reader's whole work (`oscairn-ui --log SOURCE`): `from` into the ring of `source` until it ends, and the disk kept.
pub fn run(from: impl Read + Send + 'static, folder: &Path, logs: &Path, source: &str, pid: u32, version: &str, echo: bool) {
    let mut keeper = Keeper::new(folder, logs, version);
    let name = source.to_string();
    let capture = Capture::new(folder, Box::new(move || name.clone()), pid);
    let reader = std::thread::spawn(move || capture.run(from, echo));
    while !reader.is_finished() {
        keeper.tick(Instant::now());
        // Asleep a second at a time, but not after the source has ended.
        for _ in 0..20 {
            if !reader.is_finished() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    keeper.end();
}

// ---- problems ----

/// A problem and when it was: seconds since this boot, or the boot before it was in.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub line: Line,
    /// None: this boot.
    pub earlier: Option<String>,
}
/// The warnings and errors of this boot (the ring's, which has the last minute's too) and of the earlier ones on the disk, the
/// newest first.
pub fn problems(folder: &Path, logs: &Path) -> Vec<Problem> {
    let this = boot();
    let mut boots: Vec<(String, Vec<&str>)> = Vec::new();
    let kept = read(logs, "system");
    for line in kept.lines() {
        if let Some(head) = line.strip_prefix("# boot ") {
            boots.push((head.split(',').next().unwrap_or(head).into(), Vec::new()));
        } else if let Some(b) = boots.last_mut() {
            b.1.push(line);
        }
    }
    let ring = read(folder, "problems");
    let ring: Vec<&str> = ring.lines().collect();
    let mut now: Vec<&str> = Vec::new();
    let mut out: Vec<Problem> = Vec::new();
    for (boot, lines) in &boots {
        if *boot == this {
            now.extend(lines);
        } else {
            out.extend(lines.iter().filter_map(|l| Line::parse(l)).map(|line| Problem { line, earlier: Some(boot.clone()) }));
        }
    }
    let seen: std::collections::HashSet<&str> = now.iter().copied().collect();
    let fresh: Vec<&str> = ring.into_iter().filter(|l| !seen.contains(l)).collect();
    now.extend(fresh);
    let mut now: Vec<Line> = now.into_iter().filter_map(Line::parse).collect();
    now.sort_by(|a, b| a.time.total_cmp(&b.time));
    out.extend(now.into_iter().map(|line| Problem { line, earlier: None }));
    out.reverse();
    out
}

// ---- missed blocks ----

/// What a missed-blocks line says: written by `Misses`, read back by `missed`.
fn missed_text(plugin: &str, blocks: u64) -> String {
    format!("plugin {plugin} missed {blocks} blocks")
}
/// The plugin and how many blocks, of an engine's line that says so.
pub fn missed(line: &Line) -> Option<(&str, u64)> {
    if line.source != "engine" {
        return None; // a plugin's own words are not the engine's count
    }
    let (plugin, rest) = line.text.strip_prefix("plugin ")?.split_once(" missed ")?;
    Some((plugin, rest.strip_suffix(" blocks")?.parse().ok()?))
}
/// The blocks each plugin missed, made lines: the first of a minute at once, the rest of it together at the minute's end, so
/// a plugin that misses all day writes two lines a minute. Not on the audio thread, which only counts.
#[derive(Default)]
pub struct Misses {
    minute: u64,
    /// By plugin: this minute's lines, and the blocks not yet said.
    plugins: BTreeMap<String, (u8, u64)>,
}
impl Misses {
    /// `blocks` more missed by `plugin`.
    pub fn add(&mut self, plugin: &str, blocks: u64) {
        if blocks != 0 {
            let p = self.plugins.entry(plugin.into()).or_default();
            p.1 = p.1.saturating_add(blocks);
        }
    }
    /// The lines due at `now` (seconds since boot), asked for at least once a second.
    pub fn due(&mut self, now: f64) -> Vec<String> {
        let minute = (now / 60.0) as u64;
        if minute != self.minute {
            self.minute = minute;
            self.plugins.retain(|_, p| p.1 != 0);
            self.plugins.values_mut().for_each(|p| p.0 = 0);
        }
        let closing = now % 60.0 >= 58.0;
        let mut out = Vec::new();
        for (plugin, p) in &mut self.plugins {
            if p.1 != 0 && (p.0 == 0 || closing && p.0 == 1) {
                out.push(missed_text(plugin, std::mem::take(&mut p.1)));
                p.0 += 1;
            }
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, clippy::expect_used)]
mod tests;

// SPDX-License-Identifier: AGPL-3.0-or-later
//! `capture.*` and `record.*` (json_rpc.cpp:1018-1180), plus `take_json` shared with the `record`
//! notification topic.

use super::{boolean, encode, fields, integer, invalid, join, node, number, string, Failure, Result};
use crate::json::{self, Value};
use crate::session::{RecordError, RecordFrom, RecordTap, RecordUntil, RecordWhen, Session, Take, TapKind};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const ACCEPTED: &str = r#"{"accepted":true}"#;
const EXPORT_CHUNK_BYTES: usize = 64 * 1024;

struct ExportJobState {
    state: String,
    error: String,
    folder: String,
}

struct ExportJob {
    take: u32,
    cancel: AtomicBool,
    copied: AtomicU64,
    total: AtomicU64,
    inner: Mutex<ExportJobState>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// A Session's exports: when it goes, those still copying are canceled and waited for, so none leaves a part of a copy behind.
#[derive(Default)]
pub(crate) struct ExportJobs {
    jobs: BTreeMap<u32, Arc<ExportJob>>,
    last: u32,
}
impl Drop for ExportJobs {
    fn drop(&mut self) {
        self.jobs.values().for_each(|job| job.cancel.store(true, Ordering::Relaxed)); // all of them first: they end together
        for job in self.jobs.values() {
            if let Some(worker) = lock_unpoisoned(&job.worker).take() {
                let _ = worker.join();
            }
        }
    }
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn refused(message: impl Into<String>, reason: &str) -> Failure {
    Failure::with_data(-32007, message, format!(r#"{{"reason":{}}}"#, json::quote(reason)))
}

fn map_record_error(err: RecordError) -> Failure {
    match err {
        RecordError::Memory(m) => refused(m, "memory"),
        RecordError::Invalid(m) => Failure::new(-32602, m),
        RecordError::Busy(m) => refused(m, "busy"),
        RecordError::Retro(m) | RecordError::Drive(m) | RecordError::Other(m) => Failure::new(-32005, m),
    }
}

fn map_capture_error(err: RecordError) -> Failure {
    match err {
        RecordError::Memory(m) => refused(m, "memory"),
        RecordError::Invalid(m) => Failure::with_data(-32602, m, r#"{"reason":"invalid"}"#),
        RecordError::Busy(m) => refused(m, "busy"),
        RecordError::Retro(m) | RecordError::Drive(m) | RecordError::Other(m) => Failure::new(-32005, m),
    }
}

fn take_bytes(t: &Take) -> u64 {
    let root = Path::new(&t.folder);
    let mut sum = 0_u64;
    for f in &t.files {
        if let Ok(meta) = fs::metadata(root.join(f)) {
            sum = sum.saturating_add(meta.len());
        }
    }
    sum
}

pub(super) fn take_json(t: &Take) -> String {
    let files: Vec<String> = t.files.iter().map(|f| json::quote(f)).collect();
    let overruns: Vec<String> = t.overruns.iter().map(|o| format!(r#"{{"start":{},"frames":{}}}"#, o.start, o.frames)).collect();
    format!(
        r#"{{"take":{},"state":{},"folder":{},"files":{},"start":{},"frames":{},"sampleRate":{},"overruns":{},"droppedNotes":{},"behind":{},"playing":{},"error":{},"bytes":{}}}"#,
        t.take,
        json::quote(&t.state),
        json::quote(&t.folder),
        join(&files),
        t.start,
        t.frames,
        encode(t.sample_rate),
        join(&overruns),
        t.dropped_notes,
        t.behind,
        t.playing,
        json::quote(&t.error),
        take_bytes(t),
    )
}

fn export_json(id: u32, job: &ExportJob) -> String {
    let inner = lock_unpoisoned(&job.inner);
    format!(
        r#"{{"job":{},"state":{},"copied":{},"total":{},"error":{},"folder":{}}}"#,
        id,
        json::quote(&inner.state),
        job.copied.load(Ordering::Relaxed),
        job.total.load(Ordering::Relaxed),
        json::quote(&inner.error),
        json::quote(&inner.folder),
    )
}

fn dir_regular_bytes(root: &Path) -> u64 {
    let mut total = 0_u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                if let Ok(meta) = fs::metadata(&path) {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

fn check_export_destination(from: &Path, into: &Path) -> Result<()> {
    let real_from = fs::canonicalize(from).map_err(|_| Failure::new(-32602, "no such take"))?;
    let real_into = fs::canonicalize(into).map_err(|_| Failure::new(-32602, "folder is not a folder that is there"))?;
    if real_into.starts_with(&real_from) {
        return Err(Failure::new(-32602, "cannot export a take into itself"));
    }
    Ok(())
}

fn copy_tree(job: &ExportJob, from: &Path, hidden: &Path, delay: Duration) -> std::result::Result<(), String> {
    fs::create_dir(hidden).map_err(|e| e.to_string())?;
    let mut chunk = vec![0_u8; EXPORT_CHUNK_BYTES];
    let mut stack = vec![from.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let rel = path.strip_prefix(from).map_err(|e| e.to_string())?;
            let target = hidden.join(rel);
            let ft = entry.file_type().map_err(|e| e.to_string())?;
            if ft.is_dir() {
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let mut input = fs::File::open(&path).map_err(|e| e.to_string())?;
            let mut output = fs::File::create(&target).map_err(|e| e.to_string())?;
            loop {
                if job.cancel.load(Ordering::Relaxed) {
                    return Err("canceled".to_owned());
                }
                let n = input.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if let Some(slice) = chunk.get(..n) {
                    output.write_all(slice).map_err(|_| "the drive could not be written (full?)".to_owned())?;
                }
                job.copied.fetch_add(n as u64, Ordering::Relaxed);
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
            }
        }
    }
    Ok(())
}

fn run_export(job: Arc<ExportJob>, from: PathBuf, hidden: PathBuf, to: PathBuf, delay: Duration) {
    let outcome = copy_tree(&job, &from, &hidden, delay).and_then(|()| {
        let mut inner = lock_unpoisoned(&job.inner);
        if job.cancel.load(Ordering::Relaxed) {
            return Err("canceled".to_owned());
        }
        if to.exists() {
            return Err("a folder of that name is already there".to_owned());
        }
        if let Err(e) = fs::rename(&hidden, &to) {
            return Err(format!("the copy could not be put in place: {e}"));
        }
        inner.state = "done".to_owned();
        inner.folder = to.to_string_lossy().into_owned();
        Ok(())
    });
    if let Err(err) = outcome {
        let _ = fs::remove_dir_all(&hidden);
        let mut inner = lock_unpoisoned(&job.inner);
        if job.cancel.load(Ordering::Relaxed) {
            inner.state = "canceled".to_owned();
            inner.error.clear();
        } else {
            inner.state = "failed".to_owned();
            inner.error = err;
        }
    }
}

fn parse_taps(session: &Session, p: &Value) -> Result<Vec<RecordTap>> {
    let mut taps = Vec::new();
    if let Some(raw) = p.member("taps") {
        for v in super::array(Some(raw), 256, 0)? {
            fields(v, &["kind", "port", "part", "node", "fader"])?;
            let kind = match string(v.member("kind"))? {
                "output" => TapKind::Output,
                "input" => TapKind::Input,
                "part" => TapKind::Part,
                "node" => TapKind::Node,
                "notes" => TapKind::Notes,
                _ => return Err(invalid("Unknown tap kind")),
            };
            let mut tap = RecordTap { kind, ..RecordTap::default() };
            if v.member("port").is_some() {
                tap.port = integer(v.member("port"), u32::MAX)?;
            }
            if v.member("part").is_some() {
                tap.part = integer(v.member("part"), u32::MAX)?;
            }
            if v.member("node").is_some() {
                tap.node = node(session, v.member("node"))?;
            }
            if v.member("fader").is_some() {
                let f = string(v.member("fader"))?;
                if f != "post" && f != "pre" {
                    return Err(invalid("fader is post or pre"));
                }
                tap.pre_fader = f == "pre";
            }
            taps.push(tap);
        }
    }
    Ok(taps)
}

pub(super) fn recording(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    match method {
        "capture.policy" => {
            fields(p, &["default", "max"])?;
            let default = number(p.member("default"))?;
            let max = number(p.member("max"))?;
            session.set_capture_buffer_policy(default, max);
            Ok(ACCEPTED.to_owned())
        }
        "capture.buffer" => {
            if p.member("seconds").is_some() {
                fields(p, &["seconds"])?;
                let seconds = number(p.member("seconds"))?;
                session.set_capture_buffer(seconds).map_err(map_capture_error)?;
                let memory = session.capture_buffer_bytes(seconds).map_err(map_capture_error)?;
                return Ok(format!(r#"{{"accepted":true,"seconds":{},"memory":{memory}}}"#, encode(seconds)));
            }
            fields(p, &[])?;
            let mut choices = Vec::new();
            let mut memory = Vec::new();
            for s in session.capture_buffer_choices() {
                let bytes = session.capture_buffer_bytes(s).map_err(map_capture_error)?;
                let label = encode(s);
                choices.push(format!(r#"{{"seconds":{label},"memory":{bytes}}}"#));
                memory.push(format!(r#""{label}":{bytes}"#));
            }
            Ok(format!(
                r#"{{"seconds":{},"default":{},"max":{},"choices":{},"memory":{{{}}}}}"#,
                encode(session.capture_buffer()),
                encode(session.capture_buffer_default()),
                encode(session.capture_buffer_max()),
                join(&choices),
                memory.join(","),
            ))
        }
        "record.start" => {
            fields(p, &["taps", "name", "from", "until", "keepGoing"])?;
            let taps = parse_taps(session, p)?;
            let mut when = RecordWhen::default();
            if let Some(f) = p.member("from") {
                if matches!(f, Value::String(_)) {
                    if string(Some(f))? != "now" {
                        return Err(invalid(r#"from is "now", {"secondsAgo":s} or {"bar":"next"|"last"}"#));
                    }
                } else {
                    fields(f, &["secondsAgo", "bar"])?;
                    if f.member("secondsAgo").is_some() {
                        when.from = RecordFrom::SecondsAgo;
                        when.seconds = number(f.member("secondsAgo"))?;
                        if !(0.0..=3600.0).contains(&when.seconds) {
                            return Err(invalid("secondsAgo is 0 to 3600"));
                        }
                    } else if f.member("bar").is_some() {
                        let b = string(f.member("bar"))?;
                        if b != "next" && b != "last" {
                            return Err(invalid("bar is next or last"));
                        }
                        when.from = if b == "next" { RecordFrom::NextBar } else { RecordFrom::LastBar };
                    } else {
                        return Err(invalid(r#"from is "now", {"secondsAgo":s} or {"bar":"next"|"last"}"#));
                    }
                }
            }
            if let Some(u) = p.member("until") {
                if matches!(u, Value::String(_)) {
                    if string(Some(u))? != "stop" {
                        return Err(invalid(r#"until is "stop", {"bars":n} or {"seconds":s}"#));
                    }
                } else {
                    fields(u, &["bars", "seconds"])?;
                    if u.member("bars").is_some() {
                        when.until = RecordUntil::Bars;
                        when.length = number(u.member("bars"))?;
                    } else if u.member("seconds").is_some() {
                        when.until = RecordUntil::Seconds;
                        when.length = number(u.member("seconds"))?;
                    } else {
                        return Err(invalid(r#"until is "stop", {"bars":n} or {"seconds":s}"#));
                    }
                    if !(when.length > 0.0 && when.length <= 86400.0) {
                        return Err(invalid("a take's length is more than 0 and at most a day"));
                    }
                }
            }
            if p.member("keepGoing").is_some() {
                when.keep_going = boolean(p.member("keepGoing"))?;
            }
            if when.from == RecordFrom::SecondsAgo && session.record_retro_seconds() == 0.0 {
                return Err(refused("the capture buffer is off; set capture.buffer to a length first", "off"));
            }
            let name = if p.member("name").is_some() { string(p.member("name"))? } else { "" };
            let take = session.record_start(&taps, name, when).map_err(|e| match e {
                RecordError::Retro(m) => refused(m, "retro"),
                RecordError::Invalid(m) => refused(m, "unknownTap"),
                RecordError::Busy(m) => refused(m, "busy"),
                RecordError::Memory(m) | RecordError::Drive(m) | RecordError::Other(m) => refused(m, "drive"),
            })?;
            Ok(format!(r#"{{"take":{take}}}"#))
        }
        "record.retro" => {
            fields(p, &["seconds", "taps"])?;
            let taps = parse_taps(session, p)?;
            let seconds = number(p.member("seconds"))?;
            if !(0.0..=3600.0).contains(&seconds) {
                return Err(invalid("seconds is 0 to 3600"));
            }
            session.record_retro(seconds, &taps).map_err(|e| match e {
                RecordError::Memory(m) => refused(m, "memory"),
                RecordError::Invalid(m) => refused(m, "unknownTap"),
                RecordError::Busy(m) => refused(m, "busy"),
                RecordError::Retro(m) | RecordError::Drive(m) | RecordError::Other(m) => Failure::new(-32005, m),
            })?;
            Ok(ACCEPTED.to_owned())
        }
        "record.stop" => {
            fields(p, &["take"])?;
            let take = integer(p.member("take"), u32::MAX)?;
            session.record_stop(take).map_err(map_record_error)?;
            Ok(ACCEPTED.to_owned())
        }
        "record.get" | "record.takes" => {
            fields(p, &[])?;
            let mut takes = Vec::new();
            let mut active = 0_u32;
            for t in session.record_takes() {
                if t.state == "recording" {
                    active = t.take;
                }
                takes.push(take_json(&t));
            }
            if method == "record.get" {
                Ok(format!(r#"{{"recording":{active},"retro":{{"seconds":{}}},"takes":{}}}"#, encode(session.record_retro_seconds()), join(&takes)))
            } else {
                Ok(format!(r#"{{"takes":{}}}"#, join(&takes)))
            }
        }
        "record.delete" => {
            fields(p, &["take"])?;
            let take = integer(p.member("take"), u32::MAX)?;
            session.record_delete(take).map_err(map_record_error)?;
            Ok(ACCEPTED.to_owned())
        }
        "record.rename" => {
            fields(p, &["take", "name"])?;
            let take = integer(p.member("take"), u32::MAX)?;
            let name = string(p.member("name"))?;
            session.record_rename(take, name).map_err(map_record_error)?;
            Ok(ACCEPTED.to_owned())
        }
        "record.storage" => {
            fields(p, &[])?;
            let (free, capacity) = Session::record_storage().map_err(|e| Failure::new(-32005, e))?;
            Ok(format!(r#"{{"free":{free},"capacity":{capacity}}}"#))
        }
        "record.export" => {
            fields(p, &["take", "folder"])?;
            let take = integer(p.member("take"), u32::MAX)?;
            let into = PathBuf::from(string(p.member("folder"))?);
            let all = session.record_takes();
            let found = all.into_iter().find(|t| t.take == take).ok_or_else(|| Failure::new(-32602, "no such take"))?;
            if matches!(found.state.as_str(), "recording" | "waiting" | "finishing") {
                return Err(refused("that take is still being written", "busy"));
            }
            if !into.is_absolute() || !into.is_dir() {
                return Err(Failure::new(-32602, "folder is not a folder that is there"));
            }
            let from = PathBuf::from(&found.folder);
            check_export_destination(&from, &into)?;
            let file_name = from.file_name().ok_or_else(|| Failure::new(-32602, "no such take"))?;
            let to = into.join(file_name);
            if to.exists() {
                return Err(Failure::new(-32005, "a folder of that name is already there"));
            }
            let jobs = &mut session.exports;
            let mut finished_to_remove = Vec::new();
            for (&id, existing) in &jobs.jobs {
                let running = lock_unpoisoned(&existing.inner).state == "running";
                if running && existing.take == take {
                    return Err(refused("that take is being exported already", "busy"));
                }
                if !running && jobs.jobs.len().saturating_sub(finished_to_remove.len()) > 16 {
                    finished_to_remove.push(id);
                }
            }
            for id in finished_to_remove {
                if let Some(old) = jobs.jobs.remove(&id) {
                    if let Some(handle) = lock_unpoisoned(&old.worker).take() {
                        let _ = handle.join();
                    }
                }
            }
            let total = dir_regular_bytes(&from);
            jobs.last = jobs.last.wrapping_add(1);
            let id = jobs.last;
            let job = Arc::new(ExportJob {
                take,
                cancel: AtomicBool::new(false),
                copied: AtomicU64::new(0),
                total: AtomicU64::new(total),
                inner: Mutex::new(ExportJobState { state: "running".to_owned(), error: String::new(), folder: String::new() }),
                worker: Mutex::new(None),
            });
            let delay_ms = std::env::var("OSCAIRN_EXPORT_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let hidden = into.join(format!(".exporting-{id} {}", file_name.to_string_lossy()));
            let worker_job = Arc::clone(&job);
            let handle = thread::spawn(move || run_export(worker_job, from, hidden, to, Duration::from_millis(delay_ms)));
            *lock_unpoisoned(&job.worker) = Some(handle);
            jobs.jobs.insert(id, job);
            Ok(format!(r#"{{"job":{id}}}"#))
        }
        "record.exportJob" | "record.exportCancel" => {
            fields(p, &["job"])?;
            let id = integer(p.member("job"), u32::MAX)?;
            let job = session.exports.jobs.get(&id).cloned().ok_or_else(|| Failure::new(-32602, "no such export"))?;
            if method == "record.exportCancel" {
                let _guard = lock_unpoisoned(&job.inner);
                job.cancel.store(true, Ordering::Relaxed);
                return Ok(ACCEPTED.to_owned());
            }
            Ok(export_json(id, &job))
        }
        "record.play" => {
            fields(p, &["take"])?;
            let take = integer(p.member("take"), u32::MAX)?;
            session.record_play(take).map_err(map_record_error)?;
            Ok(ACCEPTED.to_owned())
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oscairn-record-export-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn export_rejects_self_or_descendant_destination() {
        let root = scratch("self-copy");
        let take = root.join("Take 1");
        let sub = take.join("sub");
        let outside = root.join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&outside).unwrap();

        assert!(check_export_destination(&take, &take).is_err());
        assert!(check_export_destination(&take, &sub).is_err());
        assert!(check_export_destination(&take, &outside).is_ok());

        #[cfg(unix)]
        {
            let link = root.join("link-to-take");
            std::os::unix::fs::symlink(&sub, &link).unwrap();
            assert!(check_export_destination(&take, &link).is_err());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn copy_tree_skips_symlinks_and_fifos() {
        let root = scratch("non-regular");
        let from = root.join("from");
        let hidden = root.join("hidden");
        let outside = root.join("secret.txt");
        fs::create_dir_all(from.join("nested")).unwrap();
        fs::write(from.join("Main.wav"), b"audio").unwrap();
        fs::write(from.join("nested/note.txt"), b"ok").unwrap();
        fs::write(&outside, b"do not copy").unwrap();
        std::os::unix::fs::symlink(&outside, from.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&root, from.join("dir-link")).unwrap();
        let fifo = from.join("hang.fifo");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status().expect("run mkfifo");
        assert!(status.success());

        let job = ExportJob {
            take: 1,
            cancel: AtomicBool::new(false),
            copied: AtomicU64::new(0),
            total: AtomicU64::new(0),
            inner: Mutex::new(ExportJobState { state: "running".to_owned(), error: String::new(), folder: String::new() }),
            worker: Mutex::new(None),
        };
        copy_tree(&job, &from, &hidden, Duration::ZERO).expect("copy_tree should skip non-regular entries without hanging");
        assert_eq!(fs::read(hidden.join("Main.wav")).unwrap(), b"audio");
        assert_eq!(fs::read(hidden.join("nested/note.txt")).unwrap(), b"ok");
        assert!(!hidden.join("link.txt").exists());
        assert!(!hidden.join("dir-link").exists());
        assert!(!hidden.join("hang.fifo").exists());

        let _ = fs::remove_dir_all(&root);
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! `system.backup`, `system.restoreRead`, `system.restore`, `system.backupJob`, `system.backupCancel` and
//! `system.restorePackages` (docs/control-protocol.md) for the control layer: each backup, read and restore runs on a thread
//! of its own, one at a time, and is asked about by its number.
use super::{config_home, describe, stage, write, Error, Progress, Request};
use crate::backup::restore::Restore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

struct Job {
    id: u64,
    progress: Progress,
    ended: Mutex<Option<Result<Value, Error>>>,
}

struct Jobs {
    next: u64,
    jobs: Vec<Arc<Job>>,
}

static JOBS: Mutex<Jobs> = Mutex::new(Jobs { next: 1, jobs: Vec::new() });
const KEPT: usize = 16;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failure(code: i64, message: &str, reason: &str) -> Value {
    json!({"code": code, "message": message, "reason": reason})
}

fn start(work: impl FnOnce(&Progress) -> Result<Value, Error> + Send + 'static) -> Result<Value, Value> {
    let mut all = lock(&JOBS);
    if all.jobs.iter().any(|j| lock(&j.ended).is_none()) {
        return Err(failure(-32007, "another backup or restore is running", "busy"));
    }
    let job = Arc::new(Job { id: all.next, progress: Progress::default(), ended: Mutex::new(None) });
    let running = job.clone();
    std::thread::Builder::new()
        .name("oscairn-backup".into())
        .spawn(move || {
            let result = work(&running.progress);
            *lock(&running.ended) = Some(result);
        })
        .map_err(|e| failure(-32005, &e.to_string(), ""))?;
    all.next += 1;
    let id = job.id;
    all.jobs.push(job);
    if all.jobs.len() > KEPT {
        all.jobs.remove(0);
    }
    Ok(json!({"job": id}))
}

/// The word a client acts on, beside the error's text.
pub(super) fn reason(e: &Error) -> &'static str {
    match e {
        Error::Passphrase => "passphrase",
        Error::Encrypted => "encrypted",
        _ => "",
    }
}

/// `call` for the Rust control layer, which has no serde_json, in JSON text: `params` is the object it checked the fields of.
pub fn answer(home: &Path, method: &str, params: &str) -> Result<String, (i32, String, String)> {
    let params = serde_json::from_str(params).map_err(|e| (-32602, e.to_string(), String::new()))?;
    call(home, method, &params).map(|v| v.to_string()).map_err(|e| {
        let said = |key: &str| super::text(&e, key);
        (e.get("code").and_then(Value::as_i64).and_then(|c| i32::try_from(c).ok()).unwrap_or(-32005), said("message"), said("reason"))
    })
}

/// One request, its parameters' types checked here: `method` without its `system.`. The error is `{code,message,reason}`.
pub fn call(home: &Path, method: &str, p: &Value) -> Result<Value, Value> {
    let wrong = |what: &str| failure(-32602, what, "");
    if matches!(method, "backupJob" | "backupCancel") {
        let id = p["job"].as_u64().ok_or_else(|| wrong("job is a job's number"))?;
        let job = lock(&JOBS).jobs.iter().find(|j| j.id == id).cloned().ok_or_else(|| wrong("no such backup job"))?;
        if method == "backupCancel" {
            job.progress.cancel.store(true, Ordering::Relaxed);
            return Ok(json!({"accepted": true}));
        }
        let (state, error, reason, result) = match &*lock(&job.ended) {
            None => ("running", String::new(), "", Value::Null),
            Some(Ok(v)) => ("done", String::new(), "", v.clone()),
            Some(Err(Error::Canceled)) => ("canceled", String::new(), "", Value::Null),
            Some(Err(e)) => ("failed", e.to_string(), reason(e), Value::Null),
        };
        let total = job.progress.total.load(Ordering::Relaxed);
        return Ok(
            json!({"job": id, "state": state, "error": error, "reason": reason, "done": job.progress.done.load(Ordering::Relaxed).min(total), "total": total, "result": result}),
        );
    }
    let flag = |key: &str, absent: bool| p.get(key).map_or(Some(absent), Value::as_bool).ok_or_else(|| wrong(&format!("{key} is true or false")));
    if method == "restorePackages" {
        return super::wanted(home, flag("forget", false)?).map_err(|e| failure(-32005, &e.to_string(), ""));
    }
    let string = |key: &str| p[key].as_str().map(str::to_owned).ok_or_else(|| wrong(&format!("{key} is text")));
    let folder = PathBuf::from(string("folder")?);
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(wrong("folder is not a folder that is there"));
    }
    let profile = string("profile")?;
    if profile.len() > 256 {
        return Err(wrong("profile is a device profile's ID"));
    }
    let passphrase = if p.get("passphrase").is_some() { Some(string("passphrase")?) } else { None };
    let home = home.to_owned();
    match method {
        "backup" => {
            if passphrase.as_ref().is_some_and(|w| w.chars().count() < super::secrets::SHORTEST) {
                return Err(wrong(&format!("a passphrase has at least {} characters", super::secrets::SHORTEST)));
            }
            let encrypt = flag("encrypt", false)?;
            if encrypt && passphrase.is_none() {
                return Err(wrong("an encrypted backup needs a passphrase"));
            }
            start(move |progress| {
                write(
                    &Request { home: &home, config: config_home().as_deref(), folder: &folder, profile: &profile, passphrase: passphrase.as_deref(), encrypt },
                    progress,
                )
            })
        }
        "restoreRead" => start(move |_| describe(&home, &folder, &profile, passphrase.as_deref())),
        "restore" => {
            let settings = p["settings"].as_bool().ok_or_else(|| wrong("settings is true or false"))?;
            let keys = flag("keys", true)?;
            start(move |progress| {
                stage(&Restore { home: &home, folder: &folder, profile: &profile, settings, passphrase: passphrase.as_deref(), keys }, progress)
            })
        }
        _ => Err(failure(-32601, "Method not found", "")),
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an install replaces and adds, written down before each change, so an install that fails, or that a power cut or a
//! crash ends, is taken back whole (#877). The list and the copies of what was here are in a staging folder of the data
//! folder; the list is on the drive before the change it names, and its removal is the moment the install counts.
//! Taking back can itself be cut short: it uses the copies without using them up, so the next start does all of it again.

use super::assets::{register_library, remove_library};
use super::packages_install::inject_fault;
use super::packages_read::{remove_app, RECORDED_MUTEX};
use crate::files::library::{staging_folder, UNDO_LIST};
use crate::files::versions::sync_path;
use crate::files::{data_home, write_atomically_bytes};
use crate::json::{self, quote, Value};
use oscairn_package::backup::sync_all;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// Kind, then: `folder` and `file` the place in the data folder and its copy here (empty: there was none); `app` the
/// place; `asset` a library's ID, version before (empty: none) and name; `install` the package, for the log.
type Step = [String; 4];

const MAX_LIST: u64 = 16 << 20;

pub(super) struct InstallUndo {
    home: PathBuf,
    folder: PathBuf,
    /// Locked while the install runs: a list nobody holds is of a process that is gone, whatever process has its ID now.
    list: File,
    steps: Vec<Step>,
}

impl InstallUndo {
    pub(super) fn new(package: &str) -> Result<InstallUndo, String> {
        let (home, folder) = (data_home()?, staging_folder("install")?);
        fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let at = folder.join(UNDO_LIST);
        // read(true): Windows locks no file opened for appending alone
        let list = OpenOptions::new().read(true).append(true).create_new(true).open(&at).map_err(|e| format!("{}: {e}", at.display()))?;
        if list.try_lock().is_err() || !at.exists() {
            return Err(format!("cannot lock {}", at.display()));
        }
        sync_path(&folder);
        sync_path(&home);
        let mut undo = InstallUndo { home, folder, list, steps: Vec::new() };
        undo.write("install", package, "", "")?;
        Ok(undo)
    }

    fn write(&mut self, kind: &str, a: &str, b: &str, c: &str) -> Result<(), String> {
        let line = format!("[{},{},{},{}]\n", quote(kind), quote(a), quote(b), quote(c));
        self.list.write_all(line.as_bytes()).and_then(|()| self.list.sync_all()).map_err(|e| format!("{}: {e}", self.folder.display()))?;
        self.steps.push([kind, a, b, c].map(str::to_owned));
        Ok(())
    }

    /// Before `at` is written or removed: a copy of it, on the drive, and then its line.
    fn keep(&mut self, kind: &str, at: &Path) -> Result<(), String> {
        let place = at.strip_prefix(&self.home).ok().and_then(Path::to_str).ok_or_else(|| format!("{} is not in the data folder", at.display()))?.to_owned();
        if self.steps.iter().any(|[k, a, ..]| k == kind && *a == place) {
            return Ok(());
        }
        let copy = match fs::symlink_metadata(at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", at.display())),
            Ok(m) if if kind == "folder" { m.is_dir() } else { m.is_file() } => {
                let copy = self.steps.len().to_string();
                copy_tree(at, &self.folder.join(&copy))?;
                // shortcut: Windows has no call that flushes everything, so there a power cut may still find a copy short
                sync_all();
                copy
            }
            Ok(_) => return Ok(()), // a link or another kind of file: not ours to replace
        };
        self.write(kind, &place, &copy, "")
    }

    pub(super) fn folder(&mut self, at: &Path) -> Result<(), String> {
        self.keep("folder", at)
    }

    pub(super) fn file(&mut self, at: &Path) -> Result<(), String> {
        self.keep("file", at)
    }

    /// An app's version about to be put at `at`, where none is.
    pub(super) fn app(&mut self, at: &Path) -> Result<(), String> {
        let place = at.strip_prefix(&self.home).ok().and_then(Path::to_str).ok_or_else(|| format!("{} is not in the data folder", at.display()))?.to_owned();
        self.write("app", &place, "", "")
    }

    /// An asset library's registration (its tree is a `folder`).
    pub(super) fn asset(&mut self, id: &str, before: &str, name: &str) -> Result<(), String> {
        self.write("asset", id, before, name)
    }

    /// The install is whole and on the drive: from here it stays.
    pub(super) fn commit(&self) -> Result<(), String> {
        sync_all();
        forget(&self.folder)
    }

    pub(super) fn undo(&self) -> Result<(), String> {
        take_back(&self.home, &self.folder, &self.steps)
    }

    /// Removes the copies, unless the list still asks for them.
    pub(super) fn close(self) {
        let InstallUndo { folder, list, .. } = self;
        drop(list);
        if !folder.join(UNDO_LIST).exists() {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

fn forget(folder: &Path) -> Result<(), String> {
    let list = folder.join(UNDO_LIST);
    fs::remove_file(&list).map_err(|e| format!("{}: {e}", list.display()))?;
    sync_path(folder);
    Ok(())
}

fn gone(removed: std::io::Result<()>) -> std::io::Result<()> {
    removed.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// Everything back as it was, then the list removed. What fails is reported once all the rest is done, the list kept.
fn take_back(home: &Path, folder: &Path, steps: &[Step]) -> Result<(), String> {
    let mut failed: Vec<String> = Vec::new();
    let of = |kind: &'static str| steps.iter().filter(move |s| s[0] == kind);
    let assets = home.join("assets");
    for [_, id, ..] in of("asset") {
        let _ = remove_library(&assets, id); // its entry and file hashes too, which are the new version's; an error: not put in yet
    }
    for [_, at, ..] in of("app") {
        remove_app(&home.join(at));
    }
    for [_, at, copy, _] in of("folder") {
        let to = home.join(at);
        let back = gone(fs::remove_dir_all(&to)).map_err(|e| format!("{}: {e}", to.display()));
        failed.extend(back.and_then(|()| if copy.is_empty() { Ok(()) } else { copy_tree(&folder.join(copy), &to) }).err());
    }
    inject_fault("undo")?;
    for [_, id, before, name] in of("asset").filter(|s| !s[2].is_empty()) {
        failed.extend(register_library(&assets, &home.join("AssetLibraries").join(id).join(before), id, name, &[]).err());
    }
    {
        let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner); // packages.json is one of them
        for [_, at, copy, _] in of("file") {
            let to = home.join(at);
            failed.extend(if copy.is_empty() {
                gone(fs::remove_file(&to)).map_err(|e| format!("{}: {e}", to.display())).err()
            } else {
                fs::read(folder.join(copy)).map_err(|e| format!("{}: {e}", to.display())).and_then(|bytes| write_atomically_bytes(&to, &bytes)).err()
            });
        }
    }
    if !failed.is_empty() {
        return Err(failed.join("; "));
    }
    sync_all();
    forget(folder)
}

/// Takes back each install that a power cut or a crash ended, at the start and before another install. One of a process
/// still running holds its list's lock and is left alone.
pub(super) fn recover_installs(home: &Path) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        let folder = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with(".install-") && entry.file_type().is_ok_and(|t| t.is_dir());
        let at = folder.join(UNDO_LIST);
        let Some(mut list) = ours.then(|| OpenOptions::new().read(true).write(true).open(&at).ok()).flatten() else { continue };
        if list.try_lock().is_err() || !at.exists() {
            continue;
        }
        let done = read_steps(&mut list).and_then(|steps| {
            take_back(home, &folder, &steps)?;
            Ok(steps.first().map(|s| s[1].clone()).unwrap_or_default())
        });
        drop(list);
        match done {
            Ok(package) => {
                eprintln!("oscairn: the install of {package} was cut short, so what was here before it is back; install it again");
                let _ = fs::remove_dir_all(&folder);
            }
            Err(e) => eprintln!("oscairn: an install cut short could not be taken back, its copies stay in {}: {e}", folder.display()),
        }
    }
}

/// The list's whole lines: the change after one cut short was not begun.
fn read_steps(list: &mut File) -> Result<Vec<Step>, String> {
    let mut text = String::new();
    let size = list.take(MAX_LIST + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if size as u64 > MAX_LIST {
        return Err("its list is too long".to_owned());
    }
    let whole = text.rfind('\n').and_then(|end| text.get(..end)).unwrap_or_default();
    whole.lines().map(|line| read_step(line).ok_or_else(|| format!("not a step of an install: {line}"))).collect()
}

fn read_step(line: &str) -> Option<Step> {
    let Some(Value::Array(fields)) = json::parse(line.as_bytes()) else { return None };
    let text = |v: &Value| if let Value::String(s) = v { Some(s.clone()) } else { None };
    let step: Step = fields.iter().map(text).collect::<Option<Vec<_>>>()?.try_into().ok()?;
    // Never outside the data folder, nor the folder itself.
    let inside = |p: &str| !p.is_empty() && Path::new(p).components().all(|c| matches!(c, Component::Normal(_)));
    let good = match step[0].as_str() {
        "install" => true,
        "folder" | "file" | "app" => inside(&step[1]) && (step[2].is_empty() || inside(&step[2])),
        "asset" => inside(&step[1]) && (step[2].is_empty() || inside(&step[2])),
        _ => false,
    };
    good.then_some(step)
}

/// A folder or a file as another: a large file by a hard link, which an install never writes into.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    let meta = fs::symlink_metadata(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(to).map_err(failed)?;
        for entry in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.file_type().is_symlink() {
        #[cfg(unix)]
        fs::read_link(from).and_then(|target| std::os::unix::fs::symlink(target, to)).map_err(failed)?;
    } else if meta.len() < (1 << 20) || fs::hard_link(from, to).is_err() {
        fs::copy(from, to).map_err(failed)?;
    }
    Ok(())
}

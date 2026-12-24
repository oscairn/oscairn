// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Backup page (RFC 0038; ui/SETTINGS-APP.md, "Bk"): back up to a folder, with the signing keys or all of
//! it sealed by a passphrase when asked, and restore from one after a review of what it holds. The engine does the work as a job
//! (`system.backup`, `system.restoreRead`, `system.restore`, polled by `system.backupJob`); the page shows how far it is and
//! can cancel it. A restore is finished by Oscairn's next start; the Available page then has the packages it names.

use crate::client::Error;
use crate::library::files::{self, After, Files, Pressed, Want};
use crate::settings_app::{choice, failed, head, line, row, said, switch, Ctx, Page, Step as Any};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(300);
/// The engine's shortest passphrase (core/package/rust/src/backup/secrets.rs).
const SHORTEST: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Work {
    Backup,
    Read,
    Restore,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The job asked for.
    Start(Work),
    /// system.backupJob.
    Poll(Work),
    /// system.backupCancel.
    Cancel,
}

/// The question on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asked {
    Restore,
    /// The passphrase did not open the backup, or its keys: typed again for this work.
    Again(Work),
}

struct Job {
    work: Work,
    /// Its number, once the engine gave it.
    id: Option<u64>,
    percent: Option<u64>,
    canceling: bool,
}

/// A backup read, to review before it is restored.
struct Review {
    folder: PathBuf,
    holds: Value,
    /// Settings and app data here are replaced by the backup's.
    replace: bool,
    keys: bool,
    /// What opened it, when all of it is encrypted.
    passphrase: Option<String>,
}

impl Review {
    /// The packages it names that are not here.
    fn missing(&self) -> Vec<&str> {
        self.holds["packages"].as_array().into_iter().flatten().filter(|p| p["here"] != true).map(|p| p["name"].as_str().filter(|n| !n.is_empty()).or(p["id"].as_str()).unwrap_or_default()).collect()
    }
}

#[derive(Default)]
pub struct Backup {
    /// The device profile's ID, whose model's settings fit only itself.
    profile: String,
    /// Signing keys go into the next backup.
    keys: bool,
    /// All of the next backup is encrypted, the signing keys with it.
    encrypt: bool,
    chooser: Option<(Work, Files)>,
    files_dir: Option<PathBuf>,
    /// The folder chosen, for the passphrase that comes after it.
    folder: PathBuf,
    /// The passphrase typed to read an encrypted one, kept for its review.
    passphrase: Option<String>,
    /// What the keyboard's passphrase is for.
    typing: Option<Work>,
    asked: Option<Asked>,
    job: Option<Job>,
    review: Option<Review>,
    /// How the last job ended.
    ended: Vec<InfoLine>,
}

fn count(n: u64, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

fn texts(v: &Value) -> Vec<&str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The first names and how many more there are.
pub fn some<S: AsRef<str>>(names: &[S]) -> String {
    let shown = names.iter().take(8).map(S::as_ref).collect::<Vec<_>>().join(", ");
    if names.len() > 8 { format!("{shown} and {} more", names.len() - 8) } else { shown }
}

impl Backup {
    pub fn new(profile: &str) -> Backup {
        // (A desktop started without a profile is one all the same.)
        Backup { profile: if profile.is_empty() { "desktop" } else { profile }.into(), ..Default::default() }
    }

    #[cfg(test)]
    pub fn set_files_dir(&mut self, dir: PathBuf) {
        self.files_dir = Some(dir);
    }

    fn start(&mut self, work: Work, folder: &Path, passphrase: Option<&str>, c: &mut Ctx) {
        let mut params = json!({"folder": folder.to_string_lossy(), "profile": self.profile});
        if let Some(passphrase) = passphrase {
            params["passphrase"] = passphrase.into();
        }
        if work == Work::Restore {
            params["settings"] = self.review.as_ref().is_some_and(|r| r.replace).into();
            // An encrypted one is opened with its passphrase whether its keys are wanted or not.
            if let Some(r) = self.review.as_ref().filter(|r| r.passphrase.is_some()) {
                params["keys"] = r.keys.into();
            }
        }
        if work == Work::Backup && self.encrypt {
            params["encrypt"] = true.into();
        }
        self.ended.clear();
        self.job = Some(Job { work, id: None, percent: None, canceling: false });
        let method = match work {
            Work::Backup => "system.backup",
            Work::Read => "system.restoreRead",
            Work::Restore => "system.restore",
        };
        c.ask(Any::Backup(Step::Start(work)), method, params);
    }

    fn fail(&mut self, work: Work, why: &str) {
        self.job = None;
        self.ended = vec![head(match work {
            Work::Backup => "Not backed up",
            Work::Read => "The backup could not be read",
            Work::Restore => "Not restored: nothing here changed",
        })];
        self.ended.extend(failed(why));
    }

    fn ask_passphrase(&mut self, work: Work, title: &str, c: &mut Ctx) {
        self.typing = Some(work);
        c.prompt = Some((title.into(), String::new()));
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match (step, result) {
            (Step::Start(work), Ok(r)) => {
                let id = r["job"].as_u64().unwrap_or_default();
                if let Some(job) = &mut self.job {
                    job.id = Some(id);
                    // Cancel pressed before the engine had answered.
                    if job.canceling {
                        c.ask(Any::Backup(Step::Cancel), "system.backupCancel", json!({"job": id}));
                    }
                }
                c.ask(Any::Backup(Step::Poll(work)), "system.backupJob", json!({"job": id}));
            }
            (Step::Start(work) | Step::Poll(work), Err(e)) => self.fail(work, &e.message),
            (Step::Poll(work), Ok(r)) => match r["state"].as_str().unwrap_or_default() {
                "running" => {
                    let (done, total) = (r["done"].as_u64().unwrap_or(0), r["total"].as_u64().unwrap_or(0));
                    if let Some(job) = &mut self.job {
                        job.percent = (total > 0).then(|| (done as f64 / total as f64 * 100.) as u64);
                    }
                    c.ask_after(POLL, Any::Backup(Step::Poll(work)), "system.backupJob", json!({"job": r["job"]}));
                }
                "done" => self.done(work, &r["result"]),
                "canceled" => {
                    self.job = None;
                    self.ended = vec![head(if work == Work::Backup { "Backup canceled" } else { "Restore canceled: nothing here changed" })];
                }
                _ if r["reason"] == "encrypted" => {
                    self.job = None;
                    self.ask_passphrase(work, OPENS, c);
                }
                _ if r["reason"] == "passphrase" => {
                    self.job = None;
                    self.asked = Some(Asked::Again(work));
                    let (why, mut choices) = match work {
                        Work::Backup => ("The backup in this folder was encrypted with another one. Nothing was changed.", vec!["Try again".into()]),
                        Work::Read => ("It does not open this backup.", vec!["Try again".into()]),
                        Work::Restore => ("It does not open this backup's signing keys. Nothing was restored.", vec!["Try again".into(), "Restore without the keys".into()]),
                    };
                    choices.push("Cancel".into());
                    c.notice = Some(("Wrong passphrase".into(), why.into(), choices));
                }
                _ => self.fail(work, r["error"].as_str().unwrap_or("The engine did not say why")),
            },
            // The job's own end says whether it was in time.
            (Step::Cancel, _) => {}
        }
    }

    fn done(&mut self, work: Work, r: &Value) {
        self.job = None;
        match work {
            Work::Backup => {
                self.ended = vec![head("Backed up")];
                self.ended.extend(files::wrap_path(r["folder"].as_str().unwrap_or_default(), crate::library::INFO_WIDTH).iter().map(|l| line(l)));
                let (files, bytes) = (r["files"].as_u64().unwrap_or(0), r["bytes"].as_u64().unwrap_or(0));
                self.ended.extend(said(&format!("{}, {}", count(files, "file", "files"), files::size_text(bytes))));
                let keys = r["keys"].as_u64().unwrap_or(0);
                self.ended.extend(said(&if self.encrypt { format!("All of it is encrypted, with {}. No one can open it without your passphrase.", count(keys, "signing key", "signing keys")) } else if keys > 0 { format!("With {}, sealed by your passphrase. No one can open them without it.", count(keys, "signing key", "signing keys")) } else { "Without signing keys.".into() }));
                let left = texts(&r["leftOut"]);
                if !left.is_empty() {
                    self.ended.push(head("Left out"));
                    self.ended.extend(said(&some(&left)));
                }
            }
            Work::Read => {
                let keys = r["secrets"] == true;
                self.review = Some(Review { folder: self.folder.clone(), holds: r.clone(), replace: false, keys, passphrase: self.passphrase.take() });
            }
            Work::Restore => {
                let missing = self.review.take().map_or(0, |r| r.missing().len());
                self.ended = vec![head("Restart Oscairn to finish")];
                self.ended.extend(said("The backup is checked and ready. It is put in place when Oscairn next starts: quit and open it, or turn the keyboard off and on. Until then nothing here changes."));
                if missing > 0 {
                    self.ended.push(head("Then its packages"));
                    self.ended.extend(said(&format!("{} it names {} not here. After the restart, Restore packages on the Available page installs what your repositories have.", count(missing as u64, "package", "packages"), if missing == 1 { "is" } else { "are" })));
                }
            }
        }
    }

    /// What the backup holds and what restoring it means.
    fn review_info(r: &Review) -> Vec<InfoLine> {
        let h = &r.holds;
        let mut lines = vec![head("This backup")];
        lines.extend(files::wrap_path(&r.folder.to_string_lossy(), crate::library::INFO_WIDTH).iter().map(|l| line(l)));
        lines.extend(said("What it brings is added to what is here. Your own items, takes and keys are never replaced: one that differs is kept beside yours."));
        let mut section = |title: &str, about: &str, names: &[&str]| {
            if !names.is_empty() {
                lines.push(head(title));
                lines.extend(said(&format!("{about}{}", some(names))));
            }
        };
        section("Packages to install", "Used on the device it came from and not here. After the restore, Restore packages on the Available page installs them: ", &r.missing());
        section("Keys it trusts", "Restoring trusts what these publishers sign: ", &texts(&h["trusted"]));
        section("Repositories it adds", "", &texts(&h["repositories"]));
        section("For another model", "Not restored here: ", &texts(&h["otherModel"]));
        section("Not in the backup", "", &texts(&h["leftOut"]));
        lines
    }
}

/// The review's rows a press changes or acts on; what it holds is listed under them.
const RESTORE: usize = 0;
const REPLACE: usize = 1;
const KEYS: usize = 2;

const OPENS: &str = "The backup's passphrase";

impl Page for Backup {
    fn open(&mut self, _c: &mut Ctx) {}

    fn noun(&self) -> &'static str {
        "Backup"
    }

    fn rows(&self) -> Vec<SettingData> {
        if let Some((_, f)) = &self.chooser {
            return f.rows();
        }
        if let Some(job) = &self.job {
            let doing = match job.work {
                Work::Backup => "Backing up",
                Work::Read => "Reading the backup",
                Work::Restore => "Checking and copying",
            };
            let cancel = choice("Cancel", "");
            // The folder has the row its choice was pressed on, so a second press there does not cancel.
            let folder = row("Folder", self.folder.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned()));
            return vec![row(doing, job.percent.map_or("...".into(), |p| format!("{p}%"))), folder, if job.canceling { crate::settings_app::faint(cancel) } else { cancel }];
        }
        if let Some(r) = &self.review {
            let h = &r.holds;
            let keys = if h["secrets"] == true { switch("Restore signing keys", r.keys) } else { row("Signing keys", "Not in this backup") };
            let mut rows = vec![choice("Restore", ""), switch("Replace settings and app data", r.replace), keys];
            for (name, key) in [("Performances", "performances"), ("Sounds", "sounds"), ("Setlists", "setlists"), ("Other items", "items"), ("Takes", "takes"), ("Sample files", "samples"), ("Apps' data", "apps"), ("Settings", "settings")] {
                rows.push(row(name, h[key].as_u64().unwrap_or(0).to_string()));
            }
            rows.push(row("Size", files::size_text(h["bytes"].as_u64().unwrap_or(0))));
            return rows;
        }
        let keys = if self.encrypt { row("Signing keys", "Included") } else { switch("Include signing keys", self.keys) };
        vec![choice("Back up", "choose a folder"), keys, switch("Encrypt everything", self.encrypt), choice("Restore", "choose a backup")]
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        if let Some((_, f)) = &self.chooser {
            return f.info();
        }
        if let Some(job) = &self.job {
            let mut lines = vec![head("Please wait")];
            lines.extend(said(match job.work {
                Work::Backup => "You can keep playing. Do not remove the drive.",
                _ => "You can keep playing. Nothing here changes yet.",
            }));
            return lines;
        }
        if let Some(r) = &self.review {
            let mut lines = self.ended.clone();
            match at {
                Some(REPLACE) => {
                    lines.push(head("Replace settings and app data"));
                    lines.extend(said("On: this device's settings, themes and app data become the backup's. Off: only what is missing here is added."));
                }
                Some(KEYS) if r.holds["secrets"] == true => {
                    lines.push(head("Restore signing keys"));
                    lines.extend(said("They need the passphrase the backup was made with. Without it everything else can still be restored."));
                }
                _ => {}
            }
            lines.extend(Self::review_info(r));
            return lines;
        }
        let mut lines = self.ended.clone();
        match at {
            Some(1) => {
                lines.push(head("Include signing keys"));
                lines.extend(said("The keys your exports are signed with, sealed by a passphrase you type. Keep it safe: without it no one can open them."));
            }
            Some(2) => {
                lines.push(head("Encrypt everything"));
                lines.extend(said("All of the backup is sealed by a passphrase you type, your signing keys with it. Without the passphrase no one can open it, you included. The number of files, their sizes and dates still show."));
                lines.extend(said("A drive may keep traces of an earlier backup that was not encrypted."));
            }
            Some(3) => {
                lines.push(head("Restore"));
                lines.extend(said("Choose a backup's folder. You see what it holds before anything is restored."));
            }
            _ => {
                lines.push(head("Back up"));
                lines.extend(said("Your Performances, Sounds, Setlists, samples, takes, settings and app data, copied to a folder on a drive. Choose an earlier backup to bring it up to date: only what changed is copied."));
                lines.extend(said(if self.encrypt { "All of it is encrypted. Installed packages are listed, not copied." } else { "The rest is not encrypted: anyone with the drive can read it. Installed packages are listed, not copied." }));
            }
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        if let Some((work, f)) = &mut self.chooser {
            if let Pressed::Chosen(path) = f.press(at) {
                let work = *work;
                self.chooser = None;
                self.folder = path.clone();
                self.passphrase = None;
                if work == Work::Backup && self.encrypt {
                    self.ask_passphrase(work, "Passphrase for the backup", c);
                } else if work == Work::Backup && self.keys {
                    self.ask_passphrase(work, "Passphrase for the signing keys", c);
                } else {
                    self.start(work, &path, None, c);
                }
            }
            return;
        }
        if let Some(job) = &mut self.job {
            if at == 2 && !job.canceling {
                job.canceling = true;
                if let Some(id) = job.id {
                    c.ask(Any::Backup(Step::Cancel), "system.backupCancel", json!({"job": id}));
                }
            }
            return;
        }
        if let Some(r) = &mut self.review {
            match at {
                RESTORE => {
                    self.asked = Some(Asked::Restore);
                    let settings = if r.replace { "This device's settings, themes and app data are replaced by the backup's." } else { "Settings and app data that are here stay." };
                    c.notice = Some(("Restore this backup?".into(), format!("{settings} Your own items are kept. It finishes when Oscairn next starts."), vec!["Restore".into(), "Cancel".into()]));
                }
                REPLACE => r.replace = !r.replace,
                KEYS if r.holds["secrets"] == true => r.keys = !r.keys,
                _ => {}
            }
            return;
        }
        match at {
            1 if !self.encrypt => self.keys = !self.keys,
            2 => self.encrypt = !self.encrypt,
            0 | 3 => {
                self.ended.clear();
                let (work, title) = if at == 0 { (Work::Backup, "Back up to: choose a folder, or an earlier backup") } else { (Work::Read, "Restore: choose the backup's folder") };
                let dir = self.files_dir.clone().unwrap_or_else(|| files::start_dir(false));
                self.chooser = Some((work, Files::new(dir, Want::Folder, "", "", After::Folder, title)));
            }
            _ => {}
        }
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        let Some(asked) = self.asked.take() else { return };
        if let (Asked::Again(work), Some(0)) = (asked, choice) {
            return self.ask_passphrase(work, OPENS, c);
        }
        let Some((folder, keys, passphrase)) = self.review.as_ref().map(|r| (r.folder.clone(), r.keys, r.passphrase.clone())) else { return };
        match (asked, choice) {
            (Asked::Restore, Some(0)) if keys && passphrase.is_none() => self.ask_passphrase(Work::Restore, OPENS, c),
            (Asked::Restore, Some(0)) => self.start(Work::Restore, &folder, passphrase.as_deref(), c),
            (Asked::Again(Work::Restore), Some(1)) => self.start(Work::Restore, &folder, None, c),
            _ => {}
        }
    }

    fn entered(&mut self, text: &str, c: &mut Ctx) {
        let Some(work) = self.typing.take() else { return };
        if text.chars().count() < SHORTEST {
            return self.ask_passphrase(work, "At least 8 characters", c);
        }
        if work == Work::Read {
            self.passphrase = Some(text.into());
        }
        let folder = if work == Work::Restore { self.review.as_ref().map(|r| r.folder.clone()) } else { Some(self.folder.clone()) };
        if let Some(folder) = folder {
            self.start(work, &folder, Some(text), c);
        }
    }

    fn not_entered(&mut self, _c: &mut Ctx) {
        self.typing = None;
    }

    fn back(&mut self, _c: &mut Ctx) -> bool {
        // A job goes on: Back leaves the page, and it is there on return.
        self.chooser.take().is_some() || (self.job.is_none() && self.review.take().is_some())
    }

    fn path(&self) -> Vec<String> {
        match (&self.chooser, &self.review) {
            (Some((Work::Backup, _)), _) => vec!["Back up to".into()],
            (Some(_), _) | (None, Some(_)) => vec!["Restore".into()],
            _ => vec![],
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! preinstall.cpp: preinstalled packages (RFC 0031). A release ships a repository snapshot (the official repository's signed
//! root and index, and the pieces of the packages it preinstalls), which the engine installs from at its first start
//! through the normal package jobs, offline. Control thread only: started by the host, moved on by `service` and by
//! asking how it goes.

use super::packages_install::PackageJobError;
use super::packages_read::OSCAIRN_RELEASE;
use super::{Preinstall, PreinstalledPackage, Session};
use crate::files::preinstall::{read_record, remember_preinstalled, write_record};
use crate::files::repository::{blob_path, older};
use std::path::Path;

fn message(e: PackageJobError) -> String {
    match e {
        PackageJobError::Invalid(m) | PackageJobError::Busy(m) | PackageJobError::Failed(m) => m,
    }
}

impl Session {
    /// `Session::preinstall`: installs what the snapshot in `folder` holds, once per release; nothing without a snapshot.
    pub fn preinstall(&mut self, folder: &Path) -> Result<(), String> {
        if folder.as_os_str().is_empty() || !folder.join("repository.json").is_file() {
            return Ok(());
        }
        let mut state = Preinstall { state: "none".into(), release: OSCAIRN_RELEASE.into(), ..Preinstall::default() };
        let ran = read_record()?.releases.contains(&state.release); // this release ran it already
        if !ran {
            self.packages_install.preinstall_folder = folder.to_path_buf();
            state.state = "running".into();
            match self.list_repository(&folder.to_string_lossy()) {
                Ok(job) => state.job = job, // first the snapshot's index, checked as any repository's
                // finished, and recorded, by the next step
                Err(e) => state.error = format!("the packages that come with Oscairn could not be read: {}", message(e)),
            }
        }
        self.packages_install.preinstall = state;
        self.advance_preinstall()
    }

    /// `Session::preinstalled` (`packages.preinstalled`).
    pub fn preinstalled(&mut self) -> Result<Preinstall, String> {
        self.advance_preinstall()?;
        let p = &self.packages_install.preinstall;
        Ok(if p.state.is_empty() { Preinstall { state: "none".into(), release: OSCAIRN_RELEASE.into(), ..Preinstall::default() } } else { p.clone() })
    }

    /// `Session::advancePreinstall`: what the job under way came to, and the next one.
    pub(super) fn advance_preinstall(&mut self) -> Result<(), String> {
        if self.packages_install.preinstall.state != "running" {
            return Ok(());
        }
        let mut s = std::mem::take(&mut self.packages_install.preinstall);
        let result = self.step_preinstall(&mut s);
        self.packages_install.preinstall = s;
        result
    }

    fn package_installed(&mut self, id: &str) -> Result<bool, String> {
        Ok(self.installed_packages()?.iter().any(|p| p.id == id))
    }

    fn step_preinstall(&mut self, s: &mut Preinstall) -> Result<(), String> {
        if s.job != 0 {
            // A job unknown by now: another one started and took its place after it ended.
            let job = self.package_job(s.job).ok();
            if job.as_ref().is_some_and(|j| j.state == "running") {
                return Ok(());
            }
            s.job = 0;
            if let Some(at) = s.packages.iter().position(|p| p.state == "installing") {
                let Some(at) = s.packages.get_mut(at) else { return Ok(()) };
                let done = match &job {
                    Some(j) => j.state == "done",
                    None => self.package_installed(&at.id)?,
                };
                if done {
                    at.state = "installed".into();
                    remember_preinstalled(&at.id, &at.version, &s.release)?;
                } else {
                    at.state = "failed".into();
                    at.error = match job {
                        None => format!("{} was not set up: its install was interrupted", at.name),
                        // Refused code is said plainly here: nobody at first start asked to accept it, and nothing does.
                        Some(j) if j.installed.code.iter().any(|c| c.status != "trusted") => {
                            format!("{} was not set up: its signature is not from a publisher this device trusts", at.name)
                        }
                        Some(j) => format!("{} was not set up: {}", at.name, j.error),
                    };
                }
            } else {
                // The listing: each package whose pieces the snapshot holds (its manifest's, a blob named by the version's SHA-256), at that version.
                let job = job.unwrap_or_default();
                if job.state != "done" {
                    s.error = format!("the packages that come with Oscairn could not be read: {}", job.error);
                    return finish(s);
                }
                let record = read_record()?;
                for p in job.packages {
                    let mut pick: Option<&super::PackageVersion> = None;
                    for v in &p.versions {
                        if self.packages_install.preinstall_folder.join(blob_path(&v.sha256)).is_file() && pick.is_none_or(|x| older(&x.version, &v.version)) {
                            pick = Some(v);
                        }
                    }
                    let Some(pick) = pick else { continue };
                    let mut out = PreinstalledPackage {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        version: pick.version.clone(),
                        state: "waiting".into(),
                        error: String::new(),
                    };
                    let before = record.packages.iter().any(|x| x.id == p.id);
                    // The user's own wins: installed at any version, it is left as it is and updates the normal way.
                    if self.package_installed(&p.id)? {
                        out.state = "kept".into();
                        if !before {
                            remember_preinstalled(&out.id, &out.version, &s.release)?;
                        }
                    } else if before {
                        out.state = "removed".into();
                    } else if !pick.incompatible.is_empty() {
                        out.state = "failed".into();
                        out.error = format!("{} was not set up: {} cannot be installed here: {}", p.name, pick.version, pick.incompatible);
                    }
                    s.packages.push(out);
                }
            }
        }
        // The next one waiting, once no other client's package job runs; one an earlier install brought (an asset library a
        // plugin needs) is installed already.
        if self.package_job(self.packages_install.package_jobs).is_ok_and(|j| j.state == "running") {
            return Ok(());
        }
        let folder = self.packages_install.preinstall_folder.to_string_lossy().into_owned();
        for p in &mut s.packages {
            if p.state != "waiting" {
                continue;
            }
            if self.package_installed(&p.id)? {
                p.state = "installed".into();
                remember_preinstalled(&p.id, &p.version, &s.release)?;
                continue;
            }
            match self.install_from_repository(&folder, &p.id, &p.version, false, false, None, &[]) {
                Ok(job) => {
                    s.job = job;
                    p.state = "installing".into();
                    return Ok(());
                }
                Err(e) => {
                    p.state = "failed".into();
                    p.error = format!("{} was not set up: {}", p.name, message(e));
                }
            }
        }
        finish(s)
    }
}

/// The release recorded as having run its preinstall, and what failed said in one line.
fn finish(s: &mut Preinstall) -> Result<(), String> {
    (s.state, s.job) = ("done".into(), 0);
    let mut r = read_record()?;
    if !r.releases.contains(&s.release) {
        r.releases.push(s.release.clone());
    }
    write_record(&r)?;
    let failed: Vec<&str> = s.packages.iter().filter(|p| p.state == "failed").map(|p| p.error.as_str()).collect();
    if !failed.is_empty() && s.error.is_empty() {
        s.error = format!("{}. The Library's Catalog can install it.", failed.join("; "));
    }
    Ok(())
}

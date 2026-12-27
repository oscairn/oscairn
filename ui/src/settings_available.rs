// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Available page (ui/SETTINGS-APP.md P4): what the enabled repositories offer, read once when the
//! page is shown and on the bar's Refresh, nothing at rest. Each enabled repository is read as settings_repos.rs reads
//! one (`packages.list` is a job in the engine, asked about every 100 ms until it ends), one after another, and the
//! listings are joined with what is installed as the Library's Catalog joins them (catalog.rs `offers`): one
//! alphabetical list by name (the id when two share one), each row its name, the word for its kind as the Installed
//! page writes it, the version the engine would install (the newest stable one this device can, not yanked or
//! withdrawn; else the newest, faint, the panel saying why), and a state word: "Installed" when it is installed,
//! "Update from X" when an older version X is installed, nothing when it is not installed. A repository that fails to
//! read shows the app's usual failed row with the engine's words and the rest still lists.
//!
//! After a restore (settings_backup.rs) the bar also has Restore packages: those the backup names and this device lacks
//! (`system.restorePackages`), installed one after another as any other, each only from the repository it came from.

use crate::client::Error;
use crate::library::files::size_text;
use crate::apps::prompt::{clean, Answer, Prompt};
use crate::library::{install_ended, install_params, offers, older, progress_text, trust_params, why_not, CodeQuestion, CANCELED, Ended, InstallCtx, InstalledPackage, Listing, Package};
use crate::settings_app::{failed, faint, head, line, row, said, Ctx, Go, Id, Page, Step as Any};
use crate::settings_backup::some;
use crate::settings_installed::kind_word;
use crate::settings_plugins::Group;
use crate::topbar::Tool;
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// packages.repositories.
    Repos,
    /// packages.installed.
    Installed,
    /// system.restorePackages: what a restored backup names that is not here.
    Wanted,
    /// packages.list of one repository: the job.
    Listed(Repo),
    /// packages.job of that listing.
    Poll(Repo, u64),
    /// packages.install of the offer under the cursor.
    Install(InstallCtx),
    /// packages.job of that install.
    InstallPoll(InstallCtx, u64),
    /// trust.list, before the keys the code question named are trusted.
    TrustList(InstallCtx, Vec<(String, String)>),
    /// trust.set of one of them.
    TrustSet(InstallCtx),
    /// packages.cancel of the install under way.
    Cancel,
    /// plugins.compatibilityReport before an install, and after it.
    Before,
    After,
}

/// The question out: an install or update, or the code this device does not trust.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Install(Box<Offer>),
    /// A restored backup's packages: the installs that bring those the repositories have.
    Wanted(VecDeque<(String, InstallCtx)>),
    Code(InstallCtx, Box<CodeQuestion>),
    /// The install prompt (#710): the install it holds back, and the prompt at the page shown.
    Apps(InstallCtx, Box<Prompt>),
    /// Sounds an update left at an older plugin version: whether to look at them now (#893).
    Upgrades,
}

/// A repository to read: its address and this device's name for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub address: String,
    pub name: String,
}

/// A package a restored backup names that is not here: `system.restorePackages`' words, untrusted.
#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    id: String,
    name: String,
    version: String,
    repository: String,
}

const RESTORE: &str = "Restore packages";

/// One row of the list: the Catalog's offer, its kind word and its state word.
#[derive(Clone, Debug, PartialEq)]
struct Offer {
    offer: crate::library::Offer,
    kind_word: &'static str,
    /// "Installed", "Update from X", or empty when it is not installed.
    state: String,
}

impl Offer {
    fn new(offer: crate::library::Offer) -> Offer {
        // What is installed says its kind (`packages.installed` `kind`). A listing carries none, so it is read from what
        // the version holds: a plugin package holds only plugin builds, an asset package only asset files
        // (control-protocol.md, "Libraries and packages"); anything else installs as a library.
        let held: Vec<&str> = offer.version.types.iter().filter(|(_, n)| *n > 0).map(|(t, _)| t.as_str()).collect();
        let only = |kinds: &[&str]| !held.is_empty() && held.iter().all(|t| kinds.contains(t));
        let kind = match &offer.installed {
            Some(_) if !offer.record.kind.is_empty() => offer.record.kind.as_str(),
            _ if only(&["clap", "lv2"]) => "plugin",
            _ if only(&["oscairn.asset"]) => "asset",
            _ => "library",
        };
        let state = match &offer.installed {
            Some(have) if offer.update => format!("Update from {have}"),
            Some(_) => "Installed".into(),
            None => String::new(),
        };
        Offer { kind_word: kind_word(kind), state, offer }
    }

    fn name(&self) -> &str {
        self.offer.title()
    }

    fn value(&self) -> String {
        match self.state.is_empty() {
            true => format!("{} {}", self.kind_word, self.offer.version.version),
            false => format!("{} {}  ·  {}", self.kind_word, self.offer.version.version, self.state),
        }
    }

    /// Nothing here can install it and it is not installed.
    fn off(&self) -> bool {
        !self.offer.installable && self.offer.installed.is_none()
    }
}

#[derive(Default)]
pub struct Available {
    /// The enabled repositories still to read.
    queue: Vec<Repo>,
    /// Each enabled repository's listing, in the order read: its address, and this device's name for it and its packages.
    listings: Vec<(String, Listing)>,
    /// The newest version installed of each package, by id.
    installed: BTreeMap<String, InstalledPackage>,
    repos_error: String,
    installed_error: String,
    /// A repository that failed to read: "NAME (engine's words)".
    failed: Vec<String>,
    reading: bool,
    /// A listing job is out.
    active: bool,
    /// "Reading NAME...".
    progress: String,
    /// The question out, which its answer goes on with.
    asking: Option<Ask>,
    /// The name of what is being installed, for "Installing NAME VERSION...".
    naming: String,
    /// trust.set answers still to come before the install is tried again.
    trusting_left: usize,
    /// An install job is out: the rows are faint and a second cannot start.
    active_install: bool,
    /// Its job, while it can be canceled.
    job: Option<u64>,
    /// What a done install said: "NAME VERSION installed." and the job's notes.
    said: String,
    /// A failed install, or one a job already running refused: the engine's words.
    failed_install: String,
    /// The plugin versions sounds were left behind at before the install; none when that could not be read.
    behind: Option<Vec<Group>>,
    wanted: Vec<Wanted>,
    /// A restored backup's packages still to install after the one under way; none when that one is not from a backup.
    batch: Option<VecDeque<(String, InstallCtx)>>,
}

impl Available {
    /// The page is read again: what it shows cleared.
    fn reset(&mut self) {
        self.queue.clear();
        self.listings.clear();
        self.failed.clear();
        self.repos_error.clear();
        self.installed_error.clear();
        self.installed.clear();
        self.reading = true;
        self.active = false;
        self.progress.clear();
        self.asking = None;
        self.active_install = false;
        self.job = None;
        self.said.clear();
        self.failed_install.clear();
        self.batch = None;
    }

    /// What the page shows, asked for.
    fn read(c: &mut Ctx) {
        c.ask(Any::Available(Step::Repos), "packages.repositories", json!({}));
        c.ask(Any::Available(Step::Installed), "packages.installed", json!({}));
        c.ask(Any::Available(Step::Wanted), "system.restorePackages", json!({}));
    }

    /// Both lists read again, as Refresh reads them, what the installs said still shown.
    fn read_again(&mut self, c: &mut Ctx) {
        self.queue.clear();
        self.listings.clear();
        self.failed.clear();
        self.repos_error.clear();
        self.installed_error.clear();
        self.installed.clear();
        self.reading = true;
        self.active = false;
        Available::read(c);
    }

    /// The install that brings back what a backup names: from the repository it came from alone, as an ID in another proves
    /// nothing about who made it; the backup's version, else the one the engine would install.
    fn brings(&self, w: &Wanted) -> Option<(u64, InstallCtx)> {
        let from = self.listings.iter().find(|l| l.0 == w.repository)?;
        let o = offers(std::slice::from_ref(from), &self.installed, &BTreeMap::new()).into_iter().find(|o| o.package.id == w.id)?;
        let same = o.package.versions.iter().find(|v| v.version == w.version && v.incompatible.is_empty() && v.yanked.is_empty() && v.withdrawn.is_none());
        let v = same.or(o.installable.then_some(&o.version))?;
        let p = &o.package;
        Some((v.size, InstallCtx { source: o.source.clone(), id: p.id.clone(), version: v.version.clone(), publisher: p.publisher.clone(), publisher_key: p.publisher_key.clone(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None }))
    }

    /// The question before a backup's packages are installed: which are, and which no repository here has.
    fn ask_wanted(&mut self, c: &mut Ctx) {
        let (mut names, mut without, mut size, mut installs) = (vec![], vec![], 0u64, VecDeque::new());
        for w in &self.wanted {
            let name = clean(if w.name.is_empty() { &w.id } else { &w.name });
            match self.brings(w) {
                Some((bytes, ctx)) => {
                    names.push(format!("{name} {}", ctx.version));
                    size = size.saturating_add(bytes);
                    installs.push_back((name, ctx));
                }
                None => without.push(name),
            }
        }
        let mut message = String::new();
        if !names.is_empty() {
            message += &format!("{}. {} to download. ", some(&names), size_text(size));
        }
        if !without.is_empty() {
            message += &format!("Not in the repository each came from, or that one is not on here: {}.", some(&without));
        }
        let mut choices = vec!["Forget them".into(), "Cancel".into()];
        if !installs.is_empty() {
            choices.insert(0, "Install".into());
        }
        c.notice = Some((if installs.is_empty() { "The backup's packages".into() } else { "Install the backup's packages?".into() }, message.trim_end().into(), choices));
        self.asking = Some(Ask::Wanted(installs));
    }

    /// The backup's next package, or, after the last, both lists again.
    fn next_wanted(&mut self, c: &mut Ctx) {
        match self.batch.as_mut().map(VecDeque::pop_front) {
            Some(Some((name, ctx))) => {
                self.naming = name;
                self.install(ctx, c);
            }
            Some(None) => self.stop_wanted(c),
            None => {}
        }
    }

    /// No more of the backup's packages: one was canceled, declined or refused at once, or all are done.
    fn stop_wanted(&mut self, c: &mut Ctx) {
        if self.batch.take().is_some() {
            self.read_again(c);
            c.ask(Any::Available(Step::After), "plugins.compatibilityReport", json!({}));
        }
    }

    /// The rows: the Catalog's offers, each package once (one this device can install over one it cannot, then the newer
    /// version, then the first repository read), by name whatever the case, then by id.
    fn list(&self) -> Vec<Offer> {
        let mut out: Vec<Offer> = Vec::new();
        // shortcut: no plugin scan here, so a plugin that comes with the app is not "Built in" as in the Catalog.
        for o in offers(&self.listings, &self.installed, &BTreeMap::new()) {
            match out.iter_mut().find(|x| x.offer.package.id == o.package.id) {
                Some(x) if (!x.offer.installable && o.installable) || (x.offer.installable == o.installable && older(&x.offer.version.version, &o.version.version)) => *x = Offer::new(o),
                Some(_) => {}
                None => out.push(Offer::new(o)),
            }
        }
        out.sort_by(|a, b| a.name().to_lowercase().cmp(&b.name().to_lowercase()).then_with(|| a.offer.package.id.cmp(&b.offer.package.id)));
        out
    }

    /// The next enabled repository, else the end of the reading.
    fn read_next(&mut self, c: &mut Ctx) {
        if self.queue.is_empty() {
            self.active = false;
            self.reading = false;
            self.progress.clear();
            return;
        }
        let repo = self.queue.remove(0);
        self.active = true;
        self.progress = format!("Reading {}...", repo.name);
        c.ask(Any::Available(Step::Listed(repo.clone())), "packages.list", json!({"source": repo.address}));
    }

    /// The end of a listing job: still running, or what it came to.
    fn polled(&mut self, repo: Repo, job: Value, c: &mut Ctx) {
        match job["state"].as_str().unwrap_or_default() {
            "running" => c.ask_after(Duration::from_millis(100), Any::Available(Step::Poll(repo, job["job"].as_u64().unwrap_or(0))), "packages.job", json!({"job": job["job"]})),
            "done" => {
                let packages = job["packages"].as_array().into_iter().flatten().map(Package::from_json).collect();
                self.listings.push((repo.address, Listing { name: repo.name, packages }));
                self.active = false;
                self.read_next(c);
            }
            _ => {
                self.failed.push(format!("{} ({})", repo.name, job["error"].as_str().unwrap_or_default()));
                self.active = false;
                self.read_next(c);
            }
        }
    }

    /// A row's action: "Install" when nothing is installed, "Update" when an older version is, nothing when the
    /// version offered is installed.
    fn install_label(o: &Offer) -> Option<&'static str> {
        if o.state.is_empty() {
            Some("Install")
        } else if o.state.starts_with("Update from") {
            Some("Update")
        } else {
            None
        }
    }

    /// No install job out any more; `error` the engine's words when it failed.
    fn install_over(&mut self, error: &str) {
        self.active_install = false;
        self.job = None;
        self.progress.clear();
        if self.batch.is_none() {
            self.failed_install = error.to_string();
        } else if !error.is_empty() {
            // One of several: each says which it was.
            self.failed_install += &format!("{}{}: {error}", if self.failed_install.is_empty() { "" } else { " " }, self.naming);
        }
    }

    /// The install prompt's page shown, holding the install back until it is answered.
    fn ask_apps(&mut self, ctx: InstallCtx, prompt: Prompt, c: &mut Ctx) {
        let page = prompt.page();
        c.notice = Some((page.title, page.message, page.choices));
        c.notice_warning = page.warning;
        self.asking = Some(Ask::Apps(ctx, Box::new(prompt)));
    }

    /// What sounds are behind already, so only what the install leaves behind is said after it.
    fn before(&mut self, c: &mut Ctx) {
        self.behind = None;
        c.ask(Any::Available(Step::Before), "plugins.compatibilityReport", json!({}));
    }

    /// `packages.install` by the Library's own install (catalog_flow.rs `install_params`), its job asked about every
    /// 100 ms until it ends.
    fn install(&mut self, ctx: InstallCtx, c: &mut Ctx) {
        self.active_install = true;
        if self.batch.is_none() {
            self.failed_install.clear();
            self.said.clear();
        }
        self.progress = format!("Installing {} {}...", self.naming, ctx.version);
        if self.batch.is_none() {
            self.before(c);
        }
        let params = install_params(&ctx);
        c.ask(Any::Available(Step::Install(ctx)), "packages.install", params);
    }

    /// Another page's install, shown and followed here.
    pub fn bring(&mut self, ctx: InstallCtx, name: String, c: &mut Ctx) {
        self.reset();
        self.reading = false;
        self.naming = name;
        self.install(ctx, c);
    }

    /// The install ended, or not (catalog_flow.rs `install_ended`, as the Library reads it): asked again, the question for
    /// code this device does not trust, the engine's words, or what it installed and both lists read again.
    fn install_poll(&mut self, ctx: InstallCtx, job: u64, state: &Value, c: &mut Ctx) {
        let said = match install_ended(state, &ctx) {
            Ended::Running => {
                if state["progress"].is_object() {
                    self.job = Some(job);
                }
                if let Some(text) = progress_text(state) {
                    self.progress = format!("Installing {} {}... {text}", self.naming, ctx.version);
                }
                c.ask_after(Duration::from_millis(100), Any::Available(Step::InstallPoll(ctx, job)), "packages.job", json!({"job": job}));
                return;
            }
            Ended::Code(q) => {
                self.install_over("");
                c.notice = Some((q.title.clone(), q.message.clone(), q.buttons.clone()));
                self.asking = Some(Ask::Code(ctx, q));
                return;
            }
            Ended::Apps(p) => {
                self.install_over("");
                self.ask_apps(ctx, *p, c);
                return;
            }
            Ended::Canceled => {
                self.install_over(CANCELED);
                return self.stop_wanted(c);
            }
            Ended::Failed(error) => {
                self.install_over(&error);
                return self.next_wanted(c);
            }
            Ended::Done(said) => said,
        };
        #[cfg(feature = "widgets")]
        crate::widgets::installed(); // its widgets are checked (RFC 0051)
        self.install_over("");
        if let Some(rest) = &mut self.batch {
            self.said = format!("{} {said}", self.said).trim_start().into();
            // What it brought because it needs it is not installed a second time.
            let brought: Vec<&str> = state["installed"]["dependencies"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_str()).collect();
            rest.retain(|(_, ctx)| !brought.contains(&ctx.id.as_str()));
            return self.next_wanted(c);
        }
        self.said = said;
        // So what installed shows and nothing more is asked.
        self.read_again(c);
        c.ask(Any::Available(Step::After), "plugins.compatibilityReport", json!({}));
    }

    /// Sounds this install left at an older version than the one it brought: said once, with the way to them.
    fn left_behind(&mut self, report: &Value, c: &mut Ctx) {
        let Some(before) = self.behind.take() else { return };
        let left: Vec<Group> = groups(report).into_iter().filter(|g| !before.iter().any(|b| b.same_step(g))).collect();
        if left.is_empty() || self.asking.is_some() {
            return;
        }
        let which = left.iter().map(Group::sentence).collect::<Vec<_>>().join(" ");
        c.notice = Some(("Sounds saved with an older version".into(), which, vec!["Review upgrades".into(), "Not now".into()]));
        self.asking = Some(Ask::Upgrades);
    }
}

fn groups(report: &Value) -> Vec<Group> {
    report["plugins"].as_array().into_iter().flatten().map(Group::from_json).filter(Group::left_behind).collect()
}

impl Page for Available {
    fn open(&mut self, c: &mut Ctx) {
        self.reset();
        Available::read(c);
    }

    fn noun(&self) -> &'static str {
        "Available"
    }

    fn rows(&self) -> Vec<SettingData> {
        let list = self.list();
        if list.is_empty() {
            // A placeholder row, so the list is never empty and the rail past it is still reached (as Installed's is).
            return vec![faint(row("Nothing available", ""))];
        }
        list.iter()
            .map(|o| {
                let r = row(o.name(), o.value());
                if o.off() || self.active_install { faint(r) } else { r }
            })
            .collect()
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![];
        if !self.repos_error.is_empty() {
            lines.push(head("The repositories could not be read"));
            lines.extend(failed(&self.repos_error));
        }
        if !self.installed_error.is_empty() {
            lines.push(head("The installed packages could not be read"));
            lines.extend(failed(&self.installed_error));
        }
        for f in &self.failed {
            lines.push(head("Not read"));
            lines.extend(failed(f));
        }
        if !self.said.is_empty() {
            lines.push(head("Installed"));
            lines.extend(said(&self.said));
        }
        if !self.failed_install.is_empty() {
            lines.push(head("Not done"));
            lines.extend(failed(&self.failed_install));
        }
        if !self.progress.is_empty() {
            lines.push(head("Now"));
            lines.extend(said(&self.progress));
        }
        let list = self.list();
        if let Some(o) = at.and_then(|a| list.get(a)) {
            lines.push(head(o.name()));
            lines.extend(said(&o.value()));
            if !o.offer.repository.is_empty() {
                lines.extend(said(&format!("From {}", o.offer.repository)));
            }
            if o.off() {
                lines.extend(said(&format!("Cannot be installed here: {}", why_not(&o.offer.version))));
            }
        }
        if lines.is_empty() {
            lines.push(line(""));
        }
        lines
    }

    fn message(&self) -> String {
        if (self.reading || self.active || self.active_install) && !self.progress.is_empty() {
            self.progress.clone()
        } else {
            self.said.clone()
        }
    }

    fn tools(&self, at: Option<usize>) -> Vec<Tool> {
        let busy = self.reading || self.active || self.active_install;
        let list = self.list();
        let action = at.and_then(|a| list.get(a)).and_then(Available::install_label);
        let mut v = vec![Tool { label: "Refresh".into(), enabled: !busy, on: false, icon: 0 }];
        if let Some(label) = action {
            v.push(Tool { label: label.into(), enabled: !busy, on: false, icon: 0 });
        }
        if !self.wanted.is_empty() {
            v.push(Tool { label: RESTORE.into(), enabled: !busy, on: false, icon: 0 });
        }
        if self.job.is_some() {
            v.push(Tool::new("Cancel install"));
        }
        v
    }

    fn tool(&mut self, i: usize, at: Option<usize>, c: &mut Ctx) {
        let busy = self.reading || self.active || self.active_install;
        if busy {
            // Cancel is last, and the only one that does anything meanwhile.
            if let Some(job) = self.job.filter(|_| i + 1 == self.tools(at).len()) {
                c.ask(Any::Available(Step::Cancel), "packages.cancel", json!({"job": job}));
            }
            return;
        }
        if self.tools(at).get(i).is_some_and(|t| t.label == RESTORE) {
            return self.ask_wanted(c);
        }
        if i == 0 {
            self.reset();
        } else {
            // The row under the cursor is installed or updated: asked first, and only when the answer confirms.
            let Some(o) = at.and_then(|a| self.list().get(a).cloned()) else { return };
            let Some(which) = Available::install_label(&o) else { return };
            let mut message = String::new();
            if !o.offer.repository.is_empty() {
                message += &format!("It is offered by {}. ", o.offer.repository);
            }
            if o.offer.version.size > 0 {
                message += &format!("It is {}. ", size_text(o.offer.version.size));
            }
            c.notice = Some((format!("{which} {} {}?", o.name(), o.offer.version.version), message, vec![which.into(), "Cancel".into()]));
            self.asking = Some(Ask::Install(Box::new(o)));
            return;
        }
        Available::read(c);
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        // Nothing until the answer confirms; Cancel, or the question closed, sends nothing.
        match (self.asking.take(), choice) {
            (Some(Ask::Upgrades), Some(0)) => c.go = Some(Go::Page(Id::Plugins)),
            (Some(Ask::Install(o)), Some(0)) => {
                self.naming = o.name().to_string();
                let p = &o.offer.package;
                let ctx = InstallCtx { source: o.offer.source.clone(), id: p.id.clone(), version: o.offer.version.version.clone(), publisher: p.publisher.clone(), publisher_key: p.publisher_key.clone(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
                self.install(ctx, c);
            }
            (Some(Ask::Wanted(installs)), Some(0)) if !installs.is_empty() => {
                self.said.clear();
                self.failed_install.clear();
                self.batch = Some(installs);
                self.before(c);
                self.next_wanted(c);
            }
            // "Forget them", the last but Cancel.
            (Some(Ask::Wanted(installs)), Some(i)) if i == usize::from(!installs.is_empty()) => c.ask(Any::Available(Step::Wanted), "system.restorePackages", json!({"forget": true})),
            // The code question, answered as the Library's is (actions.rs `code_answer`): install anyway, or trust the keys
            // for plugins and try again.
            (Some(Ask::Code(ctx, q)), Some(i)) if Some(i) == q.anyway => self.install(InstallCtx { accept: true, ..ctx }, c),
            // The install prompt: the next page, the install again with the person's yes, or nothing installed.
            (Some(Ask::Apps(ctx, mut prompt)), choice) => match prompt.answer(choice) {
                Answer::Next(_) => self.ask_apps(ctx, *prompt, c),
                Answer::Confirmed { grant, accept } => self.install(InstallCtx { grant: crate::apps::prompt::merged(&ctx.grant, grant), accept: ctx.accept || accept, ..ctx }, c),
                Answer::Declined if self.batch.is_some() => self.stop_wanted(c),
                Answer::Declined => self.said = "Nothing installed.".into(),
            },
            (Some(Ask::Code(ctx, q)), Some(i)) if Some(i) == q.trust => {
                self.active_install = true;
                c.ask(Any::Available(Step::TrustList(ctx, q.keys.clone())), "trust.list", json!({}));
            }
            (Some(Ask::Code(..)), _) => self.stop_wanted(c),
            _ => {}
        }
    }

    fn press(&mut self, _at: usize, _c: &mut Ctx) {}
}

impl Available {
    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match (step, result) {
            (Step::Repos, Ok(r)) => {
                self.queue = r["repositories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|x| x["enabled"] == true)
                    .map(|x| Repo { address: x["address"].as_str().unwrap_or_default().to_string(), name: x["name"].as_str().unwrap_or_default().to_string() })
                    .collect();
                self.read_next(c);
            }
            (Step::Repos, Err(e)) => {
                self.repos_error = e.message;
                self.reading = false;
            }
            (Step::Installed, Ok(r)) => {
                self.installed_error.clear();
                // The newest version installed of each package, as the Catalog keeps it.
                let mut m: BTreeMap<String, InstalledPackage> = BTreeMap::new();
                for p in r["packages"].as_array().into_iter().flatten().map(InstalledPackage::from_json) {
                    match m.get(&p.id) {
                        Some(have) if !older(&have.version, &p.version) => {}
                        _ => {
                            m.insert(p.id.clone(), p);
                        }
                    }
                }
                self.installed = m;
            }
            (Step::Installed, Err(e)) => {
                self.installed_error = e.message;
            }
            (Step::Wanted, Ok(r)) => {
                let text = |p: &Value, k: &str| p[k].as_str().unwrap_or_default().to_string();
                self.wanted = r["packages"].as_array().into_iter().flatten().map(|p| Wanted { id: text(p, "id"), name: text(p, "name"), version: text(p, "version"), repository: text(p, "repository") }).collect();
            }
            (Step::Wanted, Err(e)) => self.failed.push(format!("The restored backup's packages ({})", e.message)),
            (Step::Listed(repo), Ok(r)) => match r["job"].as_u64() {
                Some(job) => c.ask_after(Duration::from_millis(100), Any::Available(Step::Poll(repo, job)), "packages.job", json!({"job": job})),
                None => {
                    self.failed.push(format!("{} (the engine gave no job)", repo.name));
                    self.active = false;
                    self.read_next(c);
                }
            },
            (Step::Listed(repo), Err(e)) => {
                self.failed.push(format!("{} ({})", repo.name, e.message));
                self.active = false;
                self.read_next(c);
            }
            (Step::Poll(repo, job_id), result) => {
                let state = match &result {
                    Ok(r) => r.clone(),
                    Err(e) => json!({"state": "failed", "error": e.message}),
                };
                if state["state"] == "running" {
                    c.ask_after(Duration::from_millis(100), Any::Available(Step::Poll(repo.clone(), job_id)), "packages.job", json!({"job": job_id}));
                } else {
                    self.polled(repo, state, c);
                }
            }
            (Step::Install(ctx), Ok(r)) => {
                let job = r["job"].as_u64().unwrap_or(0);
                c.ask_after(Duration::from_millis(100), Any::Available(Step::InstallPoll(ctx, job)), "packages.job", json!({"job": job}));
            }
            // A job already running is refused (`-32007`, reason `busy`) and says so; any other at-once failure is said.
            (Step::Install(_), Err(e)) => {
                self.install_over(&e.message);
                self.stop_wanted(c);
            }
            (Step::InstallPoll(ctx, job_id), result) => {
                let state = match &result {
                    Ok(r) => r.clone(),
                    Err(e) => json!({"state": "failed", "error": e.message}),
                };
                self.install_poll(ctx, job_id, &state, c);
            }
            (Step::TrustList(ctx, keys), Ok(r)) => {
                let had = r["keys"].as_array().cloned().unwrap_or_default();
                self.trusting_left = keys.len();
                for params in trust_params(&ctx, &keys, &had) {
                    c.ask(Any::Available(Step::TrustSet(ctx.clone())), "trust.set", params);
                }
            }
            (Step::Before, result) => self.behind = result.ok().map(|r| groups(&r)),
            // An engine that cannot say asks nothing: the install itself is done.
            (Step::After, result) => {
                if let Ok(r) = result {
                    self.left_behind(&r, c);
                }
            }
            (Step::Cancel, result) => {
                if let Err(e) = result {
                    self.failed_install = e.message; // the job goes on, and its end is said
                }
            }
            (Step::TrustList(..), Err(e)) | (Step::TrustSet(_), Err(e)) => {
                self.install_over(&e.message);
                self.stop_wanted(c);
            }
            (Step::TrustSet(ctx), Ok(_)) => {
                // The last key trusted: the install is tried again, not asking for code.
                self.trusting_left = self.trusting_left.saturating_sub(1);
                if self.trusting_left == 0 && self.active_install {
                    self.install(InstallCtx { accept: false, ..ctx }, c);
                }
            }
        }
    }
}

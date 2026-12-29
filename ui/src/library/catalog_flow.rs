// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Catalog on the Library's screen (ui/LIBRARY-APP.md D4 to D7; Catalog.cpp `read`, `readNext`, `emptySaying`, `open`;
//! LibraryPane.cpp `showCatalog`, `installPackage`, `awaitPackageJob`): the enabled repositories read one after another (each
//! `packages.list` is a job in the engine, asked about every 100 ms until it ends), the packages in four tabs, a package's
//! details, and installing one: a job asked about the same way, with the questions for code this device does not trust
//! and for a different build already here.

use super::catalog::{self, code_question, offers, CodeQuestion, Installed as InstalledPackage, Listing, Offer, Package};
use super::install::Signer;
use super::*;
use std::collections::BTreeMap;

/// The Catalog's tabs: the kind each holds, and its name (Catalog.cpp `tabs`).
pub const TABS: [(&str, &str); 4] = [("performance", "Performances"), ("sound", "Sounds"), ("plugin", "Plugins"), ("asset", "Content")];

fn noun(kind: &str) -> &'static str {
    match kind {
        "performance" => "Performance",
        "sound" => "Sound",
        "plugin" => "plugin",
        _ => "content",
    }
}

/// A repository to read: its address and this device's name for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub address: String,
    pub name: String,
}

/// An install on its way: what it is, so a question's answer can go on with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Ctx {
    pub source: String,
    pub id: String,
    pub version: String,
    pub publisher: String,
    pub publisher_key: String,
    pub replace: bool,
    /// Whether this attempt says yes to code from an unknown source.
    pub accept: bool,
    /// The builds it must hold (`packages.install`'s `locked`), sent unless null: a missing plugin's, from the Performance.
    pub locked: Value,
    /// The person's yes to what its apps may do, from the install prompt (apps/prompt.rs): sent as `grant` unless null.
    pub grant: Value,
    /// The optional parts chosen (RFC 0050): the engine's own choice when none is said.
    pub optional: Option<Vec<String>>,
}

/// An optional-part install on its way (`packages.addPart`, RFC 0050 / #718): kept so the install prompt's answer
/// can send it again with `grant` when adding the part needs to reinstall the package's app anew.
#[derive(Clone, Debug, PartialEq)]
pub struct AddPartCtx {
    pub id: String,
    pub part: String,
    /// The person's yes to what its apps may do, from the install prompt (apps/prompt.rs): sent as `grant` unless null.
    pub grant: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Req {
    /// packages.installed, for the Catalog's marks.
    Installed(u64),
    /// packages.repositories.
    Repos(u64),
    /// packages.list of one repository: the job.
    Listed(u64, Repo),
    /// packages.job of that listing.
    Poll(u64, Repo, u64),
    /// packages.install: the job.
    Install(Ctx),
    /// packages.job of the install.
    InstallPoll(Ctx, u64),
    /// packages.lookup, by number: the job (missing.rs).
    Lookup(u64),
    /// packages.job of that lookup.
    LookupPoll(u64, u64),
    /// packages.addPart: the job (#718).
    AddPart(AddPartCtx),
    /// packages.job of adding an optional part (#718).
    AddPartPoll(AddPartCtx, u64),
    /// packages.cancel of the install under way.
    Cancel,
    /// trust.list, before keys are trusted: what to ask about and the keys.
    TrustList(Ctx, Vec<(String, String)>),
    /// trust.set of one key.
    TrustSet(Ctx),
}

/// The Catalog being read and shown (Catalog.h `Catalog`).
#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    pub kind: String,
    pub search: String,
    pub all: Vec<Offer>,
    pub status: String,
    pub reading: bool,
    pub none_on: bool,
    generation: u64,
    queue: Vec<Repo>,
    read: Vec<String>,
    failed: Vec<String>,
    listings: Vec<(String, Listing)>,
    installed: BTreeMap<String, InstalledPackage>,
    installed_known: bool,
    /// Which repositories are on is known.
    repos_known: bool,
    /// A repository's job is out.
    active: bool,
}

impl Catalog {
    pub fn new(kind: &str, generation: u64) -> Catalog {
        Catalog { kind: kind.into(), search: String::new(), all: vec![], status: "Reading...".into(), reading: true, none_on: false, generation, queue: vec![], read: vec![], failed: vec![], listings: vec![], installed: BTreeMap::new(), installed_known: false, repos_known: false, active: false }
    }

    /// The offers of the tab shown that the search finds: every word of it in the name, ID, summary, publisher or a tag.
    pub fn shown(&self) -> Vec<&Offer> {
        let words: Vec<String> = self.search.split_whitespace().map(str::to_lowercase).collect();
        self.all
            .iter()
            .filter(|o| o.holds(&self.kind))
            .filter(|o| {
                let haystack = format!("{} {} {} {} {}", o.package.name, o.package.id, o.package.summary, o.package.publisher, o.package.tags.join(" ")).to_lowercase();
                words.iter().all(|w| haystack.contains(w))
            })
            .collect()
    }

    /// Why nothing is listed, once read: no repository on, none read, a search, or a tab with nothing, pointing to the tabs
    /// that have something; empty while something is listed.
    pub fn empty_saying(&self) -> String {
        if self.reading || !self.shown().is_empty() {
            return String::new();
        }
        let where_ = "Repositories are turned on and added in the Settings app, on its Package repositories page.";
        if self.none_on {
            return format!("No package repository is on. {where_}");
        }
        if self.all.is_empty() {
            return format!("{}{where_}", if self.read.is_empty() { "No repository could be read: check the connection. " } else { "The repositories you have on offer no packages. " });
        }
        if !self.search.is_empty() {
            return "Nothing here matches the search.".into();
        }
        let elsewhere: Vec<&str> = TABS.iter().filter(|(k, _)| *k != self.kind && self.all.iter().any(|o| o.holds(k))).map(|(_, l)| *l).collect();
        let list = match elsewhere.split_last() {
            None => String::new(),
            Some((last, [])) => format!(" Look under {last}."),
            Some((last, rest)) => format!(" Look under {} or {last}.", rest.join(", ")),
        };
        format!("No {} packages in the repositories you have on.{list}", noun(&self.kind))
    }

    pub fn rows(&self) -> Vec<SettingData> {
        self.shown()
            .into_iter()
            .map(|o| SettingData { label: format!("{}  {}", o.title(), o.installed.as_deref().filter(|_| o.installed.is_some()).unwrap_or(&o.version.version)).into(), value: catalog::describe(o).into(), columns: ModelRc::new(VecModel::from(catalog::columns(o).into_iter().map(slint::SharedString::from).collect::<Vec<_>>())), kind: 2, off: !(o.installable || o.installed.is_some()), ..Default::default() })
            .collect()
    }

    /// The panel: the package under the cursor, what its details would say first (summary, version, license, what is
    /// installed, publisher), then the Catalog's own state. Looking asks for nothing.
    pub fn info_at(&self, at: Option<usize>) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut lines = Vec::new();
        if let Some(o) = at.and_then(|i| self.shown().into_iter().nth(i)) {
            lines.push(head(o.title()));
            for (name, value) in catalog::facts(o).into_iter().filter(|(_, v)| !v.is_empty()).take(5) {
                lines.extend(wrap(&format!("{name}: {value}"), INFO_WIDTH).into_iter().map(line));
            }
        }
        lines.extend(self.info());
        lines
    }

    pub fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut lines = vec![head("Catalog")];
        lines.extend(wrap(&self.status, INFO_WIDTH).into_iter().map(line));
        lines.extend(wrap(&self.empty_saying(), INFO_WIDTH).into_iter().map(line));
        lines
    }
}

impl Screen {
    pub(super) fn catalog_open(&mut self, kind: &str) {
        self.catalog_generation += 1;
        let c = Catalog::new(kind, self.catalog_generation);
        let generation = c.generation;
        self.enter(Mode::Catalog(Box::new(c)));
        self.scanned = false;
        self.want_scan = true;
        self.push(Request::Pkg(Req::Installed(generation)), "packages.installed", json!({}));
        self.push(Request::Pkg(Req::Repos(generation)), "packages.repositories", json!({}));
    }

    /// The Catalog opened for the kind the Library shows ("plugin" for plugins).
    pub(super) fn catalog_for_kind(&mut self) {
        let kind = self.kind.key();
        self.catalog_open(kind);
    }

    fn catalog_mut(&mut self, generation: u64) -> Option<&mut Catalog> {
        match &mut self.mode {
            Mode::Catalog(c) if c.generation == generation => Some(c),
            _ => None,
        }
    }

    /// The plugins that come with the app, by ID: their versions (the scanner's answer).
    pub fn scanned(&mut self, bundled: BTreeMap<String, String>) {
        self.bundled = bundled;
        self.scanned = true;
        self.try_finish();
    }

    /// Whether the plugin scanner should run: asked once each time the Catalog opens.
    pub fn take_scan(&mut self) -> bool {
        std::mem::take(&mut self.want_scan)
    }

    pub(super) fn pkg_reply(&mut self, request: Req, result: Result<Value, Error>) -> bool {
        match request {
            Req::Installed(g) => {
                if let Ok(r) = &result {
                    let map: BTreeMap<String, InstalledPackage> = {
                        let mut m: BTreeMap<String, InstalledPackage> = BTreeMap::new();
                        for p in r["packages"].as_array().into_iter().flatten().map(InstalledPackage::from_json) {
                            // The newest version installed of each package.
                            match m.get(&p.id) {
                                Some(have) if !catalog::older(&have.version, &p.version) => {}
                                _ => {
                                    m.insert(p.id.clone(), p);
                                }
                            }
                        }
                        m
                    };
                    if let Some(c) = self.catalog_mut(g) {
                        c.installed = map;
                        c.installed_known = true;
                    }
                } else if let (Err(e), Some(c)) = (&result, self.catalog_mut(g)) {
                    c.status = e.message.clone();
                    c.reading = false;
                }
                self.try_finish();
            }
            Req::Repos(g) => match result {
                Ok(r) => {
                    let on: Vec<Repo> = r["repositories"].as_array().into_iter().flatten().filter(|x| x["enabled"] == true).map(|x| Repo { address: x["address"].as_str().unwrap_or_default().into(), name: x["name"].as_str().unwrap_or_default().into() }).collect();
                    if let Some(c) = self.catalog_mut(g) {
                        c.repos_known = true;
                        c.none_on = on.is_empty();
                        if on.is_empty() {
                            c.status = "No repository is on. Settings lists them.".into();
                            c.reading = false;
                        } else {
                            c.queue = on;
                            self.read_next(g);
                        }
                    }
                }
                Err(e) => {
                    if let Some(c) = self.catalog_mut(g) {
                        c.status = e.message;
                        c.reading = false;
                    }
                }
            },
            Req::Listed(g, repo) => match result {
                Ok(r) => {
                    let job = r["job"].as_u64().unwrap_or(0);
                    self.push_after(Duration::from_millis(100), Request::Pkg(Req::Poll(g, repo, job)), "packages.job", json!({"job": job}));
                }
                Err(e) => {
                    if let Some(c) = self.catalog_mut(g) {
                        c.active = false;
                        c.failed.push(format!("{} ({})", repo.name, e.message));
                    }
                    self.read_next(g);
                }
            },
            Req::Poll(g, repo, job) => {
                let state = match &result {
                    Ok(r) => r.clone(),
                    Err(e) => json!({"state": "failed", "error": e.message}),
                };
                if state["state"] == "running" {
                    self.push_after(Duration::from_millis(100), Request::Pkg(Req::Poll(g, repo, job)), "packages.job", json!({"job": job}));
                } else {
                    if let Some(c) = self.catalog_mut(g) {
                        c.active = false;
                        if state["state"] == "done" {
                            // This device's name for it, never the one its root claims.
                            let packages = state["packages"].as_array().into_iter().flatten().map(Package::from_json).collect();
                            c.listings.push((repo.address.clone(), Listing { name: repo.name.clone(), packages }));
                            c.read.push(repo.name.clone());
                        } else {
                            c.failed.push(format!("{} ({})", repo.name, state["error"].as_str().unwrap_or_default()));
                        }
                    }
                    self.read_next(g);
                }
            }
            Req::Install(ctx) => match result {
                Ok(r) => {
                    let job = r["job"].as_u64().unwrap_or(0);
                    self.push_after(Duration::from_millis(100), Request::Pkg(Req::InstallPoll(ctx, job)), "packages.job", json!({"job": job}));
                }
                Err(e) => self.not_installed(e.message),
            },
            Req::Lookup(n) => self.lookup_job(n, result),
            Req::LookupPoll(n, job) => self.lookup_poll(n, job, result),
            Req::InstallPoll(ctx, job) => return self.install_poll(ctx, job, result),
            Req::AddPart(ctx) => match result {
                Ok(r) => {
                    let job = r["job"].as_u64().unwrap_or(0);
                    self.push_after(Duration::from_millis(100), Request::Pkg(Req::AddPartPoll(ctx, job)), "packages.job", json!({"job": job}));
                }
                Err(e) => self.say(e.message),
            },
            Req::AddPartPoll(ctx, job) => return self.add_part_poll(ctx, job, result),
            Req::Cancel => {
                if let Err(e) = result {
                    self.say(e.message); // the job goes on, and its end is said
                }
            }
            Req::TrustList(ctx, keys) => self.trust_list(ctx, keys, result),
            Req::TrustSet(ctx) => self.trust_set(ctx, result),
        }
        false
    }

    /// The next repository, else the end of the reading.
    fn read_next(&mut self, g: u64) {
        let Some(c) = self.catalog_mut(g) else { return };
        if c.queue.is_empty() {
            self.try_finish();
            return;
        }
        let repo = c.queue.remove(0);
        c.active = true;
        c.status = format!("Reading {}...", repo.name);
        let address = repo.address.clone();
        self.push(Request::Pkg(Req::Listed(g, repo)), "packages.list", json!({"source": address}));
    }

    /// Once every repository is read and the app's plugins are known: the offers.
    fn try_finish(&mut self) {
        let (scanned, bundled) = (self.scanned, self.bundled.clone());
        let Mode::Catalog(c) = &mut self.mode else { return };
        if !c.reading || c.active || !c.queue.is_empty() || !c.installed_known || !c.repos_known || !scanned || c.none_on {
            return;
        }
        c.reading = false;
        c.all = offers(&c.listings, &c.installed, &bundled);
        c.status = if c.read.is_empty() { String::new() } else { format!("From {}.", c.read.join(", ")) };
        if !c.failed.is_empty() {
            c.status += &format!("{}Not read: {}.", if c.status.is_empty() { "" } else { " " }, c.failed.join("; "));
        }
        // Opened on a tab with nothing to show, it moves to the first that has something.
        let has = |c: &Catalog, k: &str| c.all.iter().any(|o| o.holds(k));
        if c.search.is_empty() && !has(c, &c.kind) {
            if let Some((k, _)) = TABS.iter().find(|(k, _)| has(c, k)) {
                c.kind = (*k).to_string();
            }
        }
    }

    /// The Catalog's tab `i`.
    pub(super) fn catalog_tab(&mut self, i: usize) {
        if let (Mode::Catalog(c), Some((k, _))) = (&mut self.mode, TABS.get(i)) {
            c.kind = (*k).to_string();
        }
        self.b.reset_cursor();
    }

    /// What an opened package says beside its details: its name, what it holds and its tags.
    pub(super) fn package_info(&self, o: &Offer) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut lines = vec![head("Package"), line(format!("{} {}", crate::apps::prompt::clean(o.title()), crate::apps::prompt::clean(&o.version.version)))];
        lines.extend(wrap(&crate::apps::prompt::clean(&o.package.summary), INFO_WIDTH).into_iter().map(line));
        if !o.package.tags.is_empty() {
            let tags: Vec<String> = o.package.tags.iter().map(|t| crate::apps::prompt::clean(t)).collect();
            lines.push(line(tags.join(", ")));
        }
        lines
    }

    /// The offer shown at row `at` of the list.
    fn offer_at(&self, at: usize) -> Option<Offer> {
        match &self.mode {
            Mode::Catalog(c) => c.shown().get(at).map(|o| (*o).clone()),
            _ => None,
        }
    }

    pub(super) fn catalog_press(&mut self, at: usize) {
        if let Some(offer) = self.offer_at(at) {
            self.enter(Mode::Package(Box::new(offer)));
        }
    }

    /// The details of an opened package: what can be done first (Install, Update to V, or the repository's build: the dial
    /// reaches it at once), then each fact a row, the download addresses after, then Back.
    pub(super) fn package_rows(o: &Offer) -> Vec<(SettingData, Option<PackageRow>)> {
        let fact = |label: &str, value: String| SettingData { label: label.into(), value: value.into(), kind: 4, ..Default::default() };
        let mut rows: Vec<(SettingData, Option<PackageRow>)> = Vec::new();
        if o.to_install() {
            let label = if o.update { format!("Update to {}", o.version.version) } else if o.other_build { "Install the repository's build".to_string() } else { "Install".to_string() };
            rows.push((SettingData { label: label.into(), value: if o.installable { String::new() } else { "not here".into() }.into(), kind: 2, off: !o.installable, ..Default::default() }, Some(PackageRow::Install)));
        }
        for (i, q) in o.version.parts.iter().enumerate() {
            let here = o.has_part(&q.id);
            // Chosen for the install above, or added to the package installed; what is here can always be removed.
            let off = !here && (!o.installable || !(o.to_install() || o.record.kind == "package"));
            rows.push((SettingData { label: o.part_name(q).into(), value: q.kind.as_str().into(), kind: 1, on: q.ticked, switch: true, off, ..Default::default() }, Some(PackageRow::Part(i))));
        }
        rows.extend(catalog::facts(o).into_iter().filter(|(n, _)| n != "Download for another device").map(|(n, v)| (fact(&n, v), None)));
        let downloads = catalog::downloads(o);
        if !downloads.is_empty() {
            rows.push((fact("Download for another device", String::new()), None));
            rows.extend(downloads.into_iter().map(|(platform, address)| (SettingData { label: format!("  {platform}").into(), value: address.into(), kind: 4, ..Default::default() }, None)));
        }
        rows.push((SettingData { label: "Back".into(), value: String::new().into(), kind: 2, ..Default::default() }, Some(PackageRow::Back)));
        rows
    }

    pub(super) fn package_press(&mut self, at: usize) {
        let Mode::Package(o) = &self.mode else { return };
        let o = (**o).clone();
        match Screen::package_rows(&o).get(at).filter(|r| !r.0.off).and_then(|r| r.1) {
            Some(PackageRow::Part(i)) => self.part_press(&o, i),
            Some(PackageRow::Back) => self.leave(),
            Some(PackageRow::Install) if o.installable => {
                // The Catalog closes and the install goes on in the Library, as the JUCE dialog's does.
                self.leave();
                self.leave();
                if o.other_build && !o.update {
                    // Over a different build only when the user says so, having seen both.
                    self.notice = Some(("Install the repository's build?".into(), catalog::replace_question(&o), vec!["Install the repository's build".into(), "Cancel".into()]));
                    self.notice_for = Some(NoticeFor::Replace(Box::new(o)));
                } else {
                    let ctx = Ctx { source: o.source.clone(), id: o.package.id.clone(), version: o.version.version.clone(), publisher: o.package.publisher.clone(), publisher_key: o.package.publisher_key.clone(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: o.optional() };
                    self.install_package(ctx);
                }
            }
            _ => {}
        }
    }

    /// An optional part's checkbox (RFC 0050): one installed is removed once the user says so; another is chosen for the
    /// install or update the page offers, or added to the package installed.
    fn part_press(&mut self, o: &Offer, i: usize) {
        let Some(part) = o.version.parts.get(i) else { return };
        if o.has_part(&part.id) {
            let name = o.part_name(part);
            self.notice = Some((format!("Remove {name}?"), format!("Its Sounds and Performances are removed. Your own copies stay, and the rest of {} is not touched.", crate::apps::prompt::clean(o.title())), vec!["Remove".into(), "Cancel".into()]));
            self.notice_for = Some(NoticeFor::RemovePart(o.package.id.clone(), part.id.clone(), name));
        } else if o.to_install() {
            if let Mode::Package(o) = &mut self.mode {
                if let Some(q) = o.version.parts.get_mut(i) {
                    q.ticked = !q.ticked;
                }
            }
        } else {
            self.leave();
            self.leave();
            self.add_package_part(AddPartCtx { id: o.package.id.clone(), part: part.id.clone(), grant: Value::Null });
        }
    }

    /// The question about replacing a different build, answered.
    pub(super) fn replace_answer(&mut self, o: Offer, choice: Option<usize>) {
        if choice == Some(0) {
            let ctx = Ctx { source: o.source.clone(), id: o.package.id.clone(), version: o.version.version.clone(), publisher: o.package.publisher.clone(), publisher_key: o.package.publisher_key.clone(), replace: true, accept: false, locked: Value::Null, grant: Value::Null, optional: o.optional() };
            self.install_package(ctx);
        }
    }

    /// `packages.addPart`: a job in the engine, asked about every 100 ms until it ends (#718).
    pub(crate) fn add_package_part(&mut self, ctx: AddPartCtx) {
        self.say(format!("Installing {}...", ctx.part));
        let params = add_part_params(&ctx);
        self.push(Request::Pkg(Req::AddPart(ctx)), "packages.addPart", params);
    }

    fn add_part_poll(&mut self, ctx: AddPartCtx, job: u64, result: Result<Value, Error>) -> bool {
        self.installing = None;
        self.install_progress = None;
        let state = match &result {
            Ok(r) => r.clone(),
            Err(e) => {
                self.say(e.message.clone());
                return false;
            }
        };
        let empty = Ctx { source: String::new(), id: ctx.id.clone(), version: String::new(), publisher: String::new(), publisher_key: String::new(), replace: false, accept: false, locked: Value::Null, grant: ctx.grant.clone(), optional: None };
        match install_ended(&state, &empty) {
            Ended::Running => {
                self.progress(&ctx.part, job, &state);
                self.push_after(Duration::from_millis(100), Request::Pkg(Req::AddPartPoll(ctx, job)), "packages.job", json!({"job": job}));
            }
            Ended::Canceled => self.say(CANCELED),
            Ended::Apps(p) => {
                self.say("");
                self.ask_apps(super::AppsAfter::AddPart(ctx), *p);
            }
            Ended::Code(_) | Ended::Failed(_) => {
                self.say("");
                self.alert("Not installed", state["error"].as_str().unwrap_or_default());
            }
            Ended::Done(said) => {
                #[cfg(feature = "widgets")]
                crate::widgets::installed(); // its widgets are checked (RFC 0051)
                self.say(said);
                self.refresh_after_job(); // its items, listed again
            }
        }
        false
    }

    /// `packages.install`: a job in the engine, asked about every 100 ms until it ends.
    pub(super) fn install_package(&mut self, ctx: Ctx) {
        self.say(format!("Installing {} {}...", ctx.id, ctx.version));
        let params = install_params(&ctx);
        self.push(Request::Pkg(Req::Install(ctx)), "packages.install", params);
    }

    /// An install still running: what has arrived, and Cancel in the top bar.
    pub(super) fn progress(&mut self, what: &str, job: u64, state: &Value) {
        if state["progress"].is_object() {
            self.installing = Some(job);
        }
        self.install_progress = super::install::Progress::from_job(job, state);
        if self.install_progress.is_some() {
            self.installing = Some(job); // Cancel from the first answer, the plan included
        }
        if let Some(text) = progress_text(state) {
            self.say(format!("Installing {what}... {text}"));
        }
    }

    /// The top bar's Cancel: the job ends as canceled, which its next answer says.
    pub fn cancel_install(&mut self) {
        if let Some(job) = self.installing {
            self.push(Request::Pkg(Req::Cancel), "packages.cancel", json!({"job": job}));
        }
    }

    fn install_poll(&mut self, ctx: Ctx, job: u64, result: Result<Value, Error>) -> bool {
        self.installing = None;
        self.install_progress = None;
        let state = match &result {
            Ok(r) => r.clone(),
            Err(e) => {
                self.not_installed(e.message.clone());
                return false;
            }
        };
        match install_ended(&state, &ctx) {
            Ended::Running => {
                self.progress(&format!("{} {}", ctx.id, ctx.version), job, &state);
                self.push_after(Duration::from_millis(100), Request::Pkg(Req::InstallPoll(ctx, job)), "packages.job", json!({"job": job}));
            }
            Ended::Canceled => {
                self.missing_next(false);
                self.say(CANCELED);
            }
            Ended::Code(q) => {
                self.say("");
                self.notice = Some((q.title.clone(), q.message.clone(), q.buttons.clone()));
                self.notice_for = Some(NoticeFor::Code(ctx, q));
            }
            Ended::Apps(p) => {
                self.say("");
                self.ask_apps(super::AppsAfter::Catalog(ctx), *p);
            }
            Ended::Failed(error) => {
                self.say("");
                self.alert("Not installed", &error);
                self.missing_next(false);
            }
            Ended::Done(said) => {
                #[cfg(feature = "widgets")]
                crate::widgets::installed(); // its widgets are checked (RFC 0051)
                self.say(said);
                self.refresh_after_job(); // its items, listed again
                self.missing_next(true);
                self.catalog_just_installed = Some(ctx.id.clone());
                self.push(Request::Compat, "plugins.compatibilityReport", json!({"open": false}));
            }
        }
        false
    }

    /// The answer to the question for code this device does not trust.
    pub(super) fn code_answer(&mut self, ctx: Ctx, q: CodeQuestion, choice: Option<usize>) {
        let Some(chosen) = choice else { return self.missing_next(false) };
        if Some(chosen) == q.anyway {
            return self.install_package(Ctx { accept: true, ..ctx });
        }
        if Some(chosen) != q.trust {
            return self.missing_next(false);
        }
        // Trust the key for plugins, beside whatever else it is trusted for, then try again.
        self.push(Request::Pkg(Req::TrustList(ctx, q.keys.clone())), "trust.list", json!({}));
    }

    /// An install that ended before its job did: said, and nothing after it installed.
    fn not_installed(&mut self, why: String) {
        self.say(why);
        self.missing_next(false);
    }

    fn trust_list(&mut self, ctx: Ctx, keys: Vec<(String, String)>, result: Result<Value, Error>) {
        let had: Vec<Value> = result.as_ref().map(|r| r["keys"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
        if let Err(e) = result {
            return self.not_installed(e.message);
        }
        self.trusting_left = keys.len();
        for params in trust_params(&ctx, &keys, &had) {
            self.push(Request::Pkg(Req::TrustSet(ctx.clone())), "trust.set", params);
        }
    }

    fn trust_set(&mut self, ctx: Ctx, result: Result<Value, Error>) {
        if let Err(e) = result {
            return self.not_installed(e.message);
        }
        // The last key trusted: the install is tried again, not asking for code.
        self.trusting_left = self.trusting_left.saturating_sub(1);
        if self.trusting_left == 0 {
            self.install_package(Ctx { accept: false, ..ctx });
        }
    }
}

// The install itself, the one way both the Catalog here and the Settings app's Available page (settings_available.rs)
// install a package from a repository: the request, what its job comes to, and the keys trusted when the user says so.

/// `packages.addPart`'s params for adding an optional part (#718).
pub fn add_part_params(ctx: &AddPartCtx) -> Value {
    let mut params = json!({"id": ctx.id, "part": ctx.part});
    if !ctx.grant.is_null() {
        params["grant"] = ctx.grant.clone();
    }
    params
}

/// `packages.install`'s params for an install.
pub fn install_params(ctx: &Ctx) -> Value {
    let mut params = json!({"source": ctx.source, "id": ctx.id, "acceptUnsignedCode": ctx.accept, "replace": ctx.replace});
    if !ctx.version.is_empty() {
        params["version"] = json!(ctx.version);
    }
    if !ctx.grant.is_null() {
        params["grant"] = ctx.grant.clone();
    }
    if let Some(optional) = &ctx.optional {
        params["optional"] = json!(optional);
    }
    if !ctx.locked.is_null() {
        params["locked"] = ctx.locked.clone();
    }
    params
}

/// "12.0 MB of 340.0 MB" of an install's `packages.job` answer; none until something is to be downloaded.
pub fn progress_text(state: &Value) -> Option<String> {
    let bytes = |k: &str| state["progress"][k].as_u64().filter(|n| *n > 0);
    let total = bytes("total")?;
    let size = super::files::size_text;
    Some(format!("{} of {}", size(bytes("downloaded").unwrap_or(0)), size(total)))
}

/// What a canceled install says.
pub const CANCELED: &str = "Canceled. Nothing was installed.";

/// What an install's `packages.job` answer comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Ended {
    /// Ask again in 100 ms.
    Running,
    /// Refused for code this device does not trust: the question to ask (its answer goes to `trust_params` or an
    /// install again with `accept`).
    Code(Box<CodeQuestion>),
    /// Refused until the person confirms what its apps may do: the install prompt (its yes goes to an install again with
    /// `grant`).
    Apps(Box<crate::apps::prompt::Prompt>),
    /// The user canceled it.
    Canceled,
    /// Failed: the engine's words.
    Failed(String),
    /// Done: "ID VERSION installed." and the notes.
    Done(String),
}

pub fn install_ended(state: &Value, ctx: &Ctx) -> Ended {
    if state["state"] == "running" {
        return Ended::Running;
    }
    let error = state["error"].as_str().unwrap_or_default().to_string();
    if state["state"] == "failed" {
        match state["reason"].as_str() {
            Some("canceled") => return Ended::Canceled,
            Some(crate::apps::prompt::REASON_UNKNOWN_SOURCE) => {
                // Code this device does not trust asks first, as installing an archive does.
                let code: Vec<Signer> = state["installed"]["code"].as_array().into_iter().flatten().map(Signer::from_json).collect();
                return Ended::Code(Box::new(code_question(&code, state["name"].as_str().unwrap_or_default(), &ctx.publisher, &ctx.publisher_key)));
            }
            Some(crate::apps::prompt::REASON_PERMISSIONS) => {
                if let Some(p) = crate::apps::prompt::Prompt::from_code(&state["installed"]["code"]) {
                    return Ended::Apps(Box::new(p));
                }
            }
            _ => {}
        }
    }
    if state["state"] == "failed" {
        return Ended::Failed(error);
    }
    let mut said = format!("{} {} installed.", state["package"].as_str().unwrap_or_default(), state["version"].as_str().unwrap_or_default());
    for n in state["installed"]["notes"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        said += &format!(" {n}.");
    }
    Ended::Done(said)
}

/// `trust.set`'s params for each key a code question named, `had` being `trust.list`'s `keys`: for plugins, beside
/// whatever else the key is trusted for; by the publisher's name only where the repository vouches for it.
pub fn trust_params(ctx: &Ctx, keys: &[(String, String)], had: &[Value]) -> Vec<Value> {
    keys.iter()
        .map(|(public, id)| {
            let (mut name, mut scope) = (if *id == ctx.publisher_key && !ctx.publisher.is_empty() { ctx.publisher.clone() } else { format!("Key {id}") }, vec!["plugins".to_string()]);
            if let Some(h) = had.iter().find(|h| h["key"] == public.as_str()) {
                name = h["name"].as_str().unwrap_or_default().to_string();
                scope = h["scope"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).chain(std::iter::once("plugins".to_string())).collect();
            }
            json!({"key": public, "name": name, "scope": scope, "revoked": false})
        })
        .collect()
}

/// What a row of an opened package does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PackageRow {
    Install,
    /// The offered version's optional part at this place.
    Part(usize),
    Back,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An offer of `kind` ("sound", "performance", ...): `holds` comes from its version's types.
    fn offer(id: &str, name: &str, kind: &str, summary: &str, tags: &[&str]) -> Offer {
        Offer {
            repository: "Example".into(),
            package: Package { id: id.into(), name: name.into(), summary: summary.into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), tags: tags.iter().map(|t| t.to_string()).collect(), ..Default::default() },
            version: catalog::Version { version: "1.0".into(), types: vec![(format!("oscairn.{kind}"), 1)], ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn noun_names_each_kind() {
        assert_eq!(noun("performance"), "Performance");
        assert_eq!(noun("sound"), "Sound");
        assert_eq!(noun("plugin"), "plugin");
        assert_eq!(noun("asset"), "content");
        assert_eq!(noun("something else"), "content", "a kind outside the tabs reads as content");
    }

    #[test]
    fn the_catalog_shows_the_kind_the_tab_holds_in_list_order() {
        let c = Catalog { kind: "sound".into(), all: vec![offer("a", "Arps", "sound", "Pads", &["warm"]), offer("b", "Bass", "sound", "Subs", &["deep"]), offer("p", "Pad", "performance", "Layers", &[])], ..Catalog::new("sound", 1) };
        let shown = c.shown();
        assert_eq!(shown.iter().map(|o| o.package.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "the performance stay off the sound tab; the first and last come in list order");
    }

    #[test]
    fn the_search_is_every_word_anywhere_in_case_insensitively() {
        let c = Catalog {
            kind: "sound".into(),
            search: "WARM  PADS".into(),
            all: vec![offer("a", "Arps", "sound", "Pads", &["warm"]), offer("b", "Bass", "sound", "Warm pads", &[]), offer("c", "Cello", "sound", "Strings", &[])],
            ..Catalog::new("sound", 1)
        };
        let shown = c.shown();
        assert_eq!(shown.iter().map(|o| o.package.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "every word, any field, either case; a two-word search matches both");
        // Out of range: a search matching nobody.
        let c = Catalog { kind: "sound".into(), search: "   no-such-word   ".into(), all: vec![offer("a", "Arps", "sound", "Pads", &[])], ..Catalog::new("sound", 1) };
        assert!(c.shown().is_empty(), "whitespace is trimmed and nothing matches");
    }

    #[test]
    fn empty_saying_is_empty_while_reading_or_listing_something() {
        let c = Catalog::new("sound", 1);
        assert!(c.reading, "new catalogs are still reading");
        assert_eq!(c.empty_saying(), "");
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.all = vec![offer("a", "Arps", "sound", "Pads", &[])];
        assert_eq!(c.empty_saying(), "", "a tab with something listed says nothing");
    }

    #[test]
    fn empty_saying_names_what_to_do_each_way() {
        let where_ = "Repositories are turned on and added in the Settings app, on its Package repositories page.";
        // No repository on.
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.none_on = true;
        assert_eq!(c.empty_saying(), format!("No package repository is on. {where_}"));
        // None could be read.
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        assert_eq!(c.empty_saying(), format!("No repository could be read: check the connection. {where_}"));
        // They read but offered nothing.
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.read.push("Example".into());
        assert_eq!(c.empty_saying(), format!("The repositories you have on offer no packages. {where_}"));
        // A search with no match.
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.all = vec![offer("a", "Arps", "sound", "Pads", &[])];
        c.search = "no-such-word".into();
        assert_eq!(c.empty_saying(), "Nothing here matches the search.");
        // This tab is empty but another has something: point to it.
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.all = vec![offer("p", "Pad", "performance", "Layers", &[])];
        assert_eq!(c.empty_saying(), "No Sound packages in the repositories you have on. Look under Performances.");
        // Nothing anywhere: a repository offering only a kind no tab holds leaves every tab empty, with no redirection.
        let others = |id: &str, name: &str| Offer { repository: "Example".into(), package: Package { id: id.into(), name: name.into(), ..Default::default() }, version: catalog::Version { version: "1.0".into(), types: vec![("oscairn.midi".into(), 1)], ..Default::default() }, ..Default::default() };
        let mut c = Catalog::new("sound", 1);
        c.reading = false;
        c.all = vec![others("d", "Drums"), others("e", "SFX")];
        assert_eq!(c.empty_saying(), "No Sound packages in the repositories you have on.");
    }

    #[test]
    fn install_params_carry_the_id_the_source_and_the_choices() {
        let ctx = Ctx { source: "https://repo.example".into(), id: "a".into(), version: "1.0".into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        assert_eq!(install_params(&ctx), json!({"source": "https://repo.example", "id": "a", "version": "1.0", "acceptUnsignedCode": false, "replace": false}));
        // An install over a build, trusting code, with no version learnable: replace on, accept on, no version.
        let ctx = Ctx { version: String::new(), replace: true, accept: true, ..ctx };
        let params = install_params(&ctx);
        assert_eq!(params, json!({"source": "https://repo.example", "id": "a", "acceptUnsignedCode": true, "replace": true}));
        assert!(params.get("version").is_none(), "an empty version is left out of the request");
    }

    #[test]
    fn ended_tells_running_a_question_a_failure_or_done() {
        let ctx = Ctx { source: "s".into(), id: "a".into(), version: "1.0".into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        assert_eq!(install_ended(&json!({"state": "running"}), &ctx), Ended::Running);
        // Not run but not failed either: done, even when a field is missing or wrong-typed. (The blank
        // phrase "  installed." it shows there is pinned as a decision, not intent.)
        assert!(matches!(install_ended(&json!({"state": 5, "package": 3}), &ctx), Ended::Done(_)), "a state neither running nor failed is done");
        assert_eq!(install_ended(&json!({"state": "failed", "error": "the server said no"}), &ctx), Ended::Failed("the server said no".into()));
        assert_eq!(install_ended(&json!({"state": "failed"}), &ctx), Ended::Failed("".into()), "a failure with no words is still a failure");
        // A state that says done and its notes: it is the phrase the UI shows.
        assert_eq!(install_ended(&json!({"state": "done", "package": "a", "version": "1.0", "installed": {"notes": ["Added to the sound bank"]}}), &ctx), Ended::Done("a 1.0 installed. Added to the sound bank.".into()));
    }

    #[test]
    fn an_app_waiting_for_the_persons_yes_brings_the_install_prompt_and_its_yes_goes_as_grant() {
        let ctx = Ctx { source: "s".into(), id: "a".into(), version: "1.0".into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        let app = json!({"kind": "app", "id": "com.example.gig", "name": "Gig", "version": "1.0", "status": "trusted", "permissions": ["play"], "granted": null});
        let state = json!({"state": "failed", "reason": "permissions", "error": "the app Gig 1.0 waits for you to confirm what it may do; install it from the install prompt", "installed": {"code": [app]}});
        assert!(matches!(install_ended(&state, &ctx), Ended::Apps(p) if p.page().title == "Install Gig?"));
        // An app named "unknown source" still brings the install prompt, not the code question.
        let named = json!({"kind": "app", "id": "com.example.unknown", "name": "unknown source", "version": "1.0", "status": "trusted", "permissions": ["play"], "granted": null});
        let state = json!({"state": "failed", "reason": "permissions", "error": "the app unknown source 1.0 waits for you to confirm what it may do; unknown source", "installed": {"code": [named]}});
        assert!(matches!(install_ended(&state, &ctx), Ended::Apps(p) if p.page().title == "Install unknown source?"));
        // Without an app that waits, the reason is only a failure.
        let state = json!({"state": "failed", "reason": "permissions", "error": "the app Gig 1.0 waits for you to confirm what it may do", "installed": {"code": []}});
        assert!(matches!(install_ended(&state, &ctx), Ended::Failed(_)));
        assert_eq!(install_params(&Ctx { grant: json!({"com.example.gig": ["play"]}), ..ctx })["grant"], json!({"com.example.gig": ["play"]}));
        let part = AddPartCtx { id: "com.example.gig-package".into(), part: "com.example.gig-package.examples".into(), grant: Value::Null };
        assert_eq!(add_part_params(&part), json!({"id": "com.example.gig-package", "part": "com.example.gig-package.examples"}));
        let granted = AddPartCtx { grant: json!({"com.example.gig": {"version": "1.0", "key": "pub", "permissions": ["play"]}}), ..part };
        assert_eq!(add_part_params(&granted)["grant"], json!({"com.example.gig": {"version": "1.0", "key": "pub", "permissions": ["play"]}}));
    }

    #[test]
    fn code_the_device_does_not_trust_asks() {
        let ctx = Ctx { source: "s".into(), id: "a".into(), version: "1.0".into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        let state = json!({"state": "failed", "reason": "unknown-source", "error": "it runs code from an unknown source: confirm what it may do 1.0 (macos-arm64) unsigned; install it accepting unsigned code to go ahead", "name": "a", "installed": {"code": [{"publicKey": "", "key": "", "status": "unsigned", "name": "confirm what it may do", "version": "1.0", "kind": "app", "platform": "macos-arm64", "permissions": ["play"]}]}});
        match install_ended(&state, &ctx) {
            Ended::Code(q) => assert_eq!(q.title, "Install unsigned code?", "a question about the unknown code, not {}", q.title),
            other => panic!("unknown-source code is a question, not {other:?}"),
        }
        // No code listed at all: still a question, not a panic.
        assert!(matches!(install_ended(&json!({"state": "failed", "reason": "unknown-source", "error": "unknown source"}), &ctx), Ended::Code(_)));
        // The words alone pick nothing: an app named after them is still only a failure without the reason.
        let state = json!({"state": "failed", "error": "the app unknown source 1.0 waits for you to confirm what it may do; unknown source", "installed": {"code": [{"kind": "app", "id": "com.example.unknown", "name": "unknown source", "version": "1.0", "status": "trusted", "permissions": ["play"], "granted": null}]}});
        assert!(matches!(install_ended(&state, &ctx), Ended::Failed(_)));
    }

    #[test]
    fn trust_params_name_the_publishers_key_and_keep_what_was_trusted() {
        let ctx = Ctx { source: "s".into(), id: "a".into(), version: "1.0".into(), publisher: "Quill".into(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        assert_eq!(trust_params(&ctx, &[("pub1".into(), "0123456789abcdef".into()), ("pub2".into(), "ffee".into())], &[]), vec![
            json!({"key": "pub1", "name": "Quill", "scope": ["plugins"], "revoked": false}),
            json!({"key": "pub2", "name": "Key ffee", "scope": ["plugins"], "revoked": false}),
        ]);
        // A key already trusted for other things keeps them, plugins added, and its held name.
        let had = vec![json!({"key": "pub1", "name": "Q the publisher", "scope": ["clap"]})];
        assert_eq!(trust_params(&ctx, &[("pub1".into(), "0123456789abcdef".into())], &had)[0], json!({"key": "pub1", "name": "Q the publisher", "scope": ["clap", "plugins"], "revoked": false}));
        // The publisher's name is used only where the repository vouches for the key.
        let ctx = Ctx { source: "s".into(), id: "a".into(), version: "1.0".into(), publisher: String::new(), publisher_key: "0123456789abcdef".into(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: None };
        assert_eq!(trust_params(&ctx, &[("pub1".into(), "0123456789abcdef".into())], &[])[0]["name"], "Key 0123456789abcdef");
    }

    #[test]
    fn an_opened_package_offers_install_or_update_and_always_back() {
        let facts = |o: &Offer| Screen::package_rows(o);
        let rows = facts(&offer("a", "Arps", "sound", "Pads", &[]));
        let (first, back) = (rows.first().unwrap(), rows.last().unwrap());
        assert_eq!((first.0.label.as_str(), first.1), ("Install", Some(PackageRow::Install)));
        assert_eq!((back.0.label.as_str(), back.1), ("Back", Some(PackageRow::Back)), "Back is last, whatever is offered");
        // Not installable on this device: the row says so and is off.
        let mut o = offer("a", "Arps", "sound", "Pads", &[]);
        o.installable = false;
        o.version.incompatible = "it has no build for this device (linux-arm64)".into();
        let rows = facts(&o);
        let first = rows.first().unwrap();
        assert_eq!(first.0.value.as_str(), "not here");
        assert!(first.0.off);
        // An update is offered in place of Install.
        let mut o = offer("a", "Arps", "sound", "Pads", &[]);
        o.installed = Some("0.9".into());
        o.update = true;
        o.version.version = "2.0".into();
        let rows = facts(&o);
        assert_eq!(rows.first().unwrap().0.label.as_str(), "Update to 2.0");
        // The repository's build when a different build is installed.
        let mut o = offer("a", "Arps", "sound", "Pads", &[]);
        o.other_build = true;
        let rows = facts(&o);
        assert_eq!(rows.first().unwrap().0.label.as_str(), "Install the repository's build");
        // Installed as built, nothing to install: only the facts and Back.
        let mut o = offer("a", "Arps", "sound", "Pads", &[]);
        o.installed = Some("1.0".into());
        let rows = facts(&o);
        assert!(rows.iter().all(|(_, row)| *row != Some(PackageRow::Install)));
        assert!(!rows.is_empty() && rows[rows.len() - 1].1 == Some(PackageRow::Back));
    }
}

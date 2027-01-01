// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Package Manager on the Library's screen (#991; ui/LIBRARY-APP.md D4 to D7; Catalog.cpp `read`, `readNext`,
//! `emptySaying`, `open`; LibraryPane.cpp `showCatalog`, `installPackage`, `awaitPackageJob`), opened from the Library's
//! Install and from the Settings app's Packages page: the enabled repositories read one after another (each
//! `packages.list` is a job in the engine, asked about every 100 ms until it ends), joined with what is installed, in
//! three views (Available, Installed, Updates) narrowed by a repository, a tag and a search; the package under the cursor
//! in the detail panel with its parts under it; and installing one: a job asked about the same way, with the questions
//! for code this device does not trust and for a different build already here. Removing one is removal.rs.

use super::catalog::{self, code_question, offers, CodeQuestion, Installed as InstalledPackage, Listing, Offer, Package};
use super::install::Signer;
use super::*;
use std::collections::BTreeMap;

/// The Package Manager's views (#991): everything the repositories offer, what is installed, what has an update. One
/// package can hold several kinds of content, so the views are not split by kind; tags narrow instead.
pub const VIEWS: [&str; 3] = ["Available", "Installed", "Updates"];
pub const AVAILABLE: usize = 0;
pub const INSTALLED: usize = 1;
pub const UPDATES: usize = 2;
/// The toolbar's and the bar's install from a file.
pub const OLIB: &str = "Install .olib...";
/// The bar's batch update action (#1037).
pub const UPDATE_ALL: &str = "Update all";

/// A sequential "Update all" run in the Package Manager (#1037).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct UpdateBatch {
    pub queue: Vec<Ctx>,
    pub current: usize,
    pub total: usize,
    pub succeeded: usize,
    pub failed: Vec<String>,
}

/// An unused older plugin version returned by `plugins.removeUnused` dry-run (#1037).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnusedPlugin {
    pub format: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub bytes: u64,
}

impl UnusedPlugin {
    pub fn from_json(v: &Value) -> Option<UnusedPlugin> {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let (format, id, version) = (text("format"), text("id"), text("version"));
        if format.is_empty() || id.is_empty() || version.is_empty() {
            return None;
        }
        Some(UnusedPlugin { format, id, version, name: crate::apps::prompt::clean(&text("name")), bytes: v["bytes"].as_u64().unwrap_or(0) })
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
    /// packages.removal of a package asked about (removal.rs).
    Removal(super::removal::Item),
    /// packages.uninstall of it.
    Uninstall(super::removal::Item),
    /// packages.installed after it, the `n`th read: asked again until the package no longer shows.
    Follow(u64, super::removal::Item, u32),
    /// packages.cancel of the install under way.
    Cancel,
    /// trust.list, before keys are trusted: what to ask about and the keys.
    TrustList(Ctx, Vec<(String, String)>),
    /// trust.set of one key.
    TrustSet(Ctx),
    /// plugins.removeUnused dry-run (`{"remove": []}`) to discover unused older versions (#1037).
    Unused(u64),
    /// plugins.removeUnused removing the listed unused older versions (#1037).
    RemoveUnused(u64),
}

/// The Package Manager being read and shown (Catalog.h `Catalog`, #991).
#[derive(Clone, Debug, PartialEq)]
pub struct Catalog {
    /// The view shown: AVAILABLE, INSTALLED or UPDATES.
    pub view: usize,
    pub search: String,
    /// The repository chosen in the sidebar (its name), empty for all.
    pub repo: String,
    /// The tag chosen in the sidebar, empty for none.
    pub tag: String,
    pub all: Vec<Offer>,
    pub status: String,
    pub reading: bool,
    pub none_on: bool,
    /// The enabled repositories, as the sidebar lists them.
    pub repos: Vec<Repo>,
    generation: u64,
    queue: Vec<Repo>,
    read: Vec<String>,
    failed: Vec<String>,
    listings: Vec<(String, Listing)>,
    pub(super) installed: BTreeMap<String, InstalledPackage>,
    installed_known: bool,
    /// Which repositories are on is known.
    repos_known: bool,
    /// A repository's job is out.
    active: bool,
    /// The row last under the cursor (its repository and package): the panel and the bar keep it while the cursor is on
    /// the row under the top bar or on the bar itself.
    pub chosen: Option<(String, String)>,
    /// Unused older plugin versions that can be reclaimed (`plugins.removeUnused` dry-run, #1037).
    pub unused: Vec<UnusedPlugin>,
}

impl Catalog {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn new(view: usize, generation: u64) -> Catalog {
        Catalog { view, search: String::new(), repo: String::new(), tag: String::new(), all: vec![], status: "Reading...".into(), reading: true, none_on: false, repos: vec![], generation, queue: vec![], read: vec![], failed: vec![], listings: vec![], installed: BTreeMap::new(), installed_known: false, repos_known: false, active: false, chosen: None, unused: vec![] }
    }

    /// Updatable, installable offers, deduplicated by package ID (#1037).
    pub fn updatable_offers(&self) -> Vec<Offer> {
        let mut seen = std::collections::BTreeSet::new();
        self.all
            .iter()
            .filter(|o| o.update && o.installable && seen.insert(o.package.id.clone()))
            .cloned()
            .collect()
    }

    /// Total bytes reclaimable from unused older plugin versions (#1037).
    pub fn unused_bytes(&self) -> u64 {
        self.unused.iter().fold(0u64, |acc, u| acc.saturating_add(u.bytes))
    }

    /// Whether an offer belongs in `view`: Available lists every repository's offer, Installed what is here (one row a
    /// package; its parts live under it), Updates what has a newer version to install.
    fn in_view(o: &Offer, view: usize) -> bool {
        match view {
            INSTALLED => o.installed.is_some() && !o.built_in,
            UPDATES => o.update,
            _ => !o.source.is_empty(),
        }
    }

    /// The offers of the view, of the repository chosen, every word of the search in the name, ID, summary, publisher or
    /// a tag: before the tag narrows them (the sidebar counts the tags of these).
    fn untagged(&self) -> Vec<&Offer> {
        let words: Vec<String> = self.search.split_whitespace().map(str::to_lowercase).collect();
        let mut seen = std::collections::BTreeSet::new();
        self.all
            .iter()
            .filter(|o| Catalog::in_view(o, self.view))
            .filter(|o| self.repo.is_empty() || o.repository == self.repo)
            // Installed once, however many repositories offer it.
            .filter(|o| self.view != INSTALLED || seen.insert(o.package.id.clone()))
            .filter(|o| {
                let haystack = format!("{} {} {} {} {}", o.package.name, o.package.id, o.package.summary, o.package.publisher, o.package.tags.join(" ")).to_lowercase();
                words.iter().all(|w| haystack.contains(w))
            })
            .collect()
    }

    /// The offers listed: the view's, narrowed by the repository, the tag and the search.
    pub fn shown(&self) -> Vec<&Offer> {
        self.untagged().into_iter().filter(|o| self.tag.is_empty() || o.package.tags.contains(&self.tag)).collect()
    }

    /// How many offers of the view each repository has (the search and the tag left out), all first.
    pub fn repo_counts(&self) -> Vec<(String, usize)> {
        let of = |name: &str| self.all.iter().filter(|o| Catalog::in_view(o, self.view) && (name.is_empty() || o.repository == name)).count();
        std::iter::once((String::new(), of(""))).chain(self.repos.iter().map(|r| (r.name.clone(), of(&r.name)))).collect()
    }

    /// The tags of the offers the view, repository and search leave, each with how many hold it, by name.
    pub fn tags(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for o in self.untagged() {
            for t in &o.package.tags {
                *counts.entry(t.clone()).or_default() += 1;
            }
        }
        // The tag chosen stays offered, so it can be let go of.
        if !self.tag.is_empty() {
            counts.entry(self.tag.clone()).or_default();
        }
        counts.into_iter().collect()
    }

    /// How many updates there are, for the tab's name.
    pub fn updates(&self) -> usize {
        self.all.iter().filter(|o| o.update).map(|o| &o.package.id).collect::<std::collections::BTreeSet<_>>().len()
    }

    /// The tabs' names: the views, Updates with its count.
    pub fn tab_names(&self) -> Vec<String> {
        let n = self.updates();
        VIEWS.iter().map(|v| if *v == "Updates" && n > 0 { format!("Updates ({n})") } else { (*v).to_string() }).collect()
    }

    /// Why nothing is listed, once read: no repository on, none read, a search or filter, or an empty view; empty while
    /// something is listed.
    pub fn empty_saying(&self) -> String {
        if self.reading || !self.shown().is_empty() {
            return String::new();
        }
        let where_ = "Repositories are turned on and added in the Settings app, on its Package repositories page.";
        if self.view == INSTALLED && self.search.is_empty() && self.repo.is_empty() && self.tag.is_empty() {
            return "Nothing is installed from a package yet.".into();
        }
        if self.view == UPDATES && self.search.is_empty() && self.repo.is_empty() && self.tag.is_empty() {
            return "Everything installed is up to date.".into();
        }
        if self.none_on && self.view == AVAILABLE {
            return format!("No package repository is on. {where_}");
        }
        if self.all.is_empty() && self.view == AVAILABLE {
            return format!("{}{where_}", if self.read.is_empty() { "No repository could be read: check the connection. " } else { "The repositories you have on offer no packages. " });
        }
        "Nothing here matches the search and filters.".into()
    }

    pub fn rows(&self) -> Vec<SettingData> {
        self.shown().into_iter().map(row_of).collect()
    }

    /// The detail panel: the package under the cursor (its parts grouped under it), then the Package Manager's own state.
    /// Looking asks for nothing.
    pub fn info_at(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = at.and_then(|i| self.shown().into_iter().nth(i)).map(detail).unwrap_or_default();
        lines.extend(self.info());
        lines
    }

    pub fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let said: Vec<InfoLine> = wrap(&self.status, INFO_WIDTH).into_iter().chain(wrap(&self.empty_saying(), INFO_WIDTH)).filter(|l| !l.is_empty()).map(line).collect();
        if said.is_empty() {
            return vec![];
        }
        std::iter::once(head("Packages")).chain(said).collect()
    }
}

/// A row: its name, then its tags, publisher and version (the update's after an arrow), and its status at the end.
pub fn row_of(o: &Offer) -> SettingData {
    let clean = crate::apps::prompt::clean;
    let version = match (&o.installed, o.update) {
        (Some(v), true) if !v.is_empty() => format!("{} → {}", clean(v), clean(&o.version.version)),
        (Some(v), _) if !v.is_empty() => clean(v),
        _ => clean(&o.version.version),
    };
    let mut about: Vec<String> = o.package.tags.iter().take(3).map(|t| clean(t)).collect();
    let by = if o.package.publisher.is_empty() { &o.repository } else { &o.package.publisher };
    if !by.is_empty() {
        about.push(clean(by));
    }
    if !version.is_empty() {
        about.push(format!("v{version}"));
    }
    if o.installed.is_some() && o.record.withdrawn.as_ref().is_some_and(|w| !w.reason.is_empty()) {
        about.push("withdrawn".into());
    }
    SettingData { label: clean(o.title()).into(), detail: about.join(" · ").into(), status: o.state().into(), kind: 2, fluid: true, off: !(o.installable || o.installed.is_some()), ..Default::default() }
}

/// The primary action for an offer: Update, Install (the repository's build over a different one), Uninstall; none for
/// what cannot be installed here or comes with the app.
pub fn action_of(o: &Offer) -> Option<&'static str> {
    if o.update && o.installable {
        Some("Update")
    } else if o.other_build && o.installable {
        Some("Install the repository's build")
    } else if o.installed.is_none() && o.installable {
        Some("Install")
    } else if o.installed.is_some() && !o.built_in {
        Some("Uninstall")
    } else {
        None
    }
}

/// The detail panel of one package: its name, version, where from and who signed it, its tags and summary, then its
/// parts under it (required ones marked so, optional ones ticked when here or chosen), then the rest of its facts. It
/// reads as a summary: nothing in it is a control.
pub fn detail(o: &Offer) -> Vec<InfoLine> {
    let clean = crate::apps::prompt::clean;
    let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
    let line = |t: String| InfoLine { text: t.into(), ..Default::default() };
    let mut lines = vec![InfoLine { text: clean(o.title()).into(), role: 1, ..Default::default() }];
    let version = o.installed.clone().filter(|v| !v.is_empty() && !o.update).unwrap_or_else(|| o.version.version.clone());
    let signed = if !o.package.publisher_key.is_empty() || !o.record.signers.is_empty() { "Signed" } else { "Unsigned" };
    let from = if o.repository.is_empty() { "installed from a file".to_string() } else { clean(&o.repository) };
    lines.push(line([format!("v{}", clean(&version)), from, signed.to_string()].join(" · ")));
    if !o.package.tags.is_empty() {
        lines.extend(wrap(&o.package.tags.iter().map(|t| clean(t)).collect::<Vec<_>>().join(", "), INFO_WIDTH).into_iter().map(line));
    }
    lines.extend(wrap(&clean(&o.package.summary), INFO_WIDTH).into_iter().map(line));
    let mark = crate::apps::publisher_mark(&o.record.publisher_status);
    if !mark.is_empty() {
        lines.push(InfoLine { text: mark.into(), failed: true, ..Default::default() });
    }
    // The parts (RFC 0050): what the index lists, else what is installed; never rows of their own (#995: unnamed internal
    // parts fall back to their kind or are omitted, and duplicate labels are collapsed).
    let mut parts: Vec<(String, &str, bool)> = Vec::new();
    for q in &o.version.required {
        let label = o.part_name(q);
        if !label.is_empty() {
            parts.push((label, "required", true));
        }
    }
    for q in &o.version.parts {
        let label = o.part_name(q);
        if !label.is_empty() {
            parts.push((label, "optional", q.ticked || o.has_part(&q.id)));
        }
    }
    for p in &o.record.parts {
        let listed = !p.id.is_empty() && o.version.required.iter().chain(&o.version.parts).any(|q| q.id == p.id);
        if listed {
            continue;
        }
        let cleaned_name = clean(&p.name);
        let label = if !cleaned_name.is_empty() {
            cleaned_name
        } else if !p.id.is_empty() {
            clean(p.id.strip_prefix(&format!("{}.", o.package.id)).unwrap_or(&p.id))
        } else {
            match p.kind.as_str() {
                "build" | "plugin" => "Plugin".to_string(),
                "app" => "App".to_string(),
                "assets" | "asset" => "Assets".to_string(),
                "library" => "Library".to_string(),
                _ => String::new(),
            }
        };
        if !label.is_empty() && !parts.iter().any(|(existing, _, _)| existing == &label) {
            parts.push((label, "installed", true));
        }
    }
    if !parts.is_empty() {
        lines.push(head("Included parts"));
        lines.extend(parts.into_iter().map(|(name, role, on)| line(format!("{} {name}  ·  {role}", if on { "✓" } else { "+" }))));
    }
    if o.source.is_empty() {
        return lines;
    }
    lines.push(head("Details"));
    for (name, value) in catalog::facts(o).into_iter().filter(|(n, v)| !v.is_empty() && !matches!(n.as_str(), "Summary" | "Download for another device")) {
        lines.extend(wrap(&format!("{name}: {value}"), INFO_WIDTH).into_iter().map(line));
    }
    lines
}

impl Screen {
    /// The Package Manager opened on `view`, from the Library or the Settings app (#991).
    pub fn catalog_open(&mut self, view: usize) {
        self.catalog_generation += 1;
        let c = Catalog::new(view, self.catalog_generation);
        let generation = c.generation;
        self.enter(Mode::Catalog(Box::new(c)));
        self.scanned = false;
        self.want_scan = true;
        self.push(Request::Pkg(Req::Installed(generation)), "packages.installed", json!({}));
        self.push(Request::Pkg(Req::Repos(generation)), "packages.repositories", json!({}));
        self.push(Request::Pkg(Req::Unused(generation)), "plugins.removeUnused", json!({"remove": []}));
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
    /// True once when a package or plugin install/removal completed and the shell should re-scan plugins (#1008).
    pub fn take_rescan_plugins(&mut self) -> bool {
        std::mem::take(&mut self.want_rescan_plugins)
    }

    pub fn take_scan(&mut self) -> bool {
        std::mem::take(&mut self.want_scan)
    }

    /// The Settings app's Package repositories page asked for from the sidebar: adding one (true), or as it is.
    pub fn take_repositories(&mut self) -> Option<bool> {
        self.repositories.take()
    }

    /// The Package Manager opened for another screen (the Settings app's Packages page): its Back goes back there.
    pub fn packages_for(&mut self, view: usize) {
        self.catalog_open(view);
        self.asker = true;
    }

    /// The bar's actions in the Package Manager: the package's primary action, Update all when updates exist,
    /// its optional parts, Clean up unused versions when reclaimable, an install from a file, and Cancel while an install runs.
    pub(super) fn catalog_acts(&self) -> Vec<Tool> {
        let o = self.offer_shown();
        let mut tools = vec![];
        let primary = o.as_ref().and_then(action_of);
        if let Some(action) = primary {
            tools.push(Tool::new(action));
        }
        // Installed with something else first (an update, the repository's build): Uninstall still on the bar.
        if primary != Some("Uninstall") && o.as_ref().is_some_and(|o| o.installed.is_some() && !o.built_in) {
            tools.push(Tool::new("Uninstall"));
        }
        if o.as_ref().is_some_and(|o| !o.version.parts.is_empty()) {
            tools.push(Tool::new("Parts..."));
        }
        if let Mode::Catalog(c) = &self.mode {
            if self.update_batch.is_none() && !c.updatable_offers().is_empty() {
                tools.push(Tool::new(UPDATE_ALL));
            }
            if self.update_batch.is_none() && !self.cleaning_unused && !c.unused.is_empty() {
                tools.push(Tool::new(format!("Clean up unused ({})", super::files::size_text(c.unused_bytes()))));
            }
        }
        tools.push(Tool::new(OLIB));
        if self.installing.is_some() {
            tools.push(Tool::new("Cancel install"));
        }
        tools
    }

    /// Bar action `i` in the Package Manager.
    pub(super) fn catalog_tool(&mut self, i: usize) {
        let Some(t) = self.catalog_acts().into_iter().nth(i) else { return };
        match t.label.as_str() {
            "Parts..." => self.parts_menu(),
            UPDATE_ALL => self.update_all_start(),
            l if l.starts_with("Clean up unused") => self.cleanup_unused_start(),
            OLIB => self.import_file(),
            "Cancel install" => self.cancel_install(),
            "Uninstall" => {
                if let Some(o) = self.offer_shown() {
                    self.removal_start(super::removal::Item::of(&o));
                }
            }
            _ => {
                if let Some(o) = self.offer_shown() {
                    self.catalog_action(o);
                }
            }
        }
    }

    /// Starts sequential updates for every updatable package in the Catalog (#1037).
    pub fn update_all_start(&mut self) {
        if self.update_batch.is_some() || self.installing.is_some() {
            return;
        }
        let offers = match &self.mode {
            Mode::Catalog(c) => c.updatable_offers(),
            _ => return,
        };
        if offers.is_empty() {
            return;
        }
        let queue: Vec<Ctx> = offers
            .into_iter()
            .map(|o| Ctx {
                source: o.source.clone(),
                id: o.package.id.clone(),
                version: o.version.version.clone(),
                publisher: o.package.publisher.clone(),
                publisher_key: o.package.publisher_key.clone(),
                replace: false,
                accept: false,
                locked: Value::Null,
                grant: Value::Null,
                optional: o.optional(),
            })
            .collect();
        let total = queue.len();
        self.update_batch = Some(UpdateBatch { queue, current: 0, total, succeeded: 0, failed: Vec::new() });
        self.update_batch_next();
    }

    fn update_batch_next(&mut self) {
        let next = self.update_batch.as_mut().and_then(|b| {
            if b.queue.is_empty() {
                None
            } else {
                b.current += 1;
                Some((b.queue.remove(0), b.current, b.total))
            }
        });
        if let Some((ctx, current, total)) = next {
            self.say(format!("Updating {current} of {total}…"));
            let params = install_params(&ctx);
            self.push(Request::Pkg(Req::Install(ctx)), "packages.install", params);
        } else if let Some(batch) = self.update_batch.take() {
            let summary = if batch.failed.is_empty() {
                format!("Updated {} {}.", batch.succeeded, if batch.succeeded == 1 { "package" } else { "packages" })
            } else if batch.succeeded > 0 {
                format!("Updated {} of {} ({} failed).", batch.succeeded, batch.total, batch.failed.len())
            } else {
                format!("Update failed for {} {}.", batch.failed.len(), if batch.failed.len() == 1 { "package" } else { "packages" })
            };
            self.say(summary);
            self.refresh_after_job();
            self.push(Request::Compat, "plugins.compatibilityReport", json!({"open": false}));
        }
    }

    /// Records a failure on the active Update all batch and advances to the next package (#1037).
    pub(super) fn update_batch_fail(&mut self, reason: String) {
        if let Some(b) = &mut self.update_batch {
            b.failed.push(reason);
            self.update_batch_next();
        }
    }

    /// Removes all discovered unused older plugin versions (`plugins.removeUnused`, #1037).
    pub fn cleanup_unused_start(&mut self) {
        if self.cleaning_unused {
            return;
        }
        let (g, remove) = match &self.mode {
            Mode::Catalog(c) if !c.unused.is_empty() => (
                c.generation,
                c.unused.iter().map(|u| json!({"format": u.format, "id": u.id, "version": u.version})).collect::<Vec<_>>(),
            ),
            _ => return,
        };
        self.cleaning_unused = true;
        self.say("Cleaning up unused versions...");
        self.push(Request::Pkg(Req::RemoveUnused(g)), "plugins.removeUnused", json!({"remove": remove}));
    }

    /// The toolbar's Install .olib...: the file chooser, for an archive to install.
    pub fn olib(&mut self) {
        self.import_file();
        self.show();
    }

    /// The detail panel's button: the primary action of the package it shows.
    pub fn panel_action(&mut self) {
        if let Some(o) = self.offer_shown() {
            self.catalog_action(o);
        }
        self.show();
    }

    pub(super) fn pkg_reply(&mut self, request: Req, result: Result<Value, Error>) -> bool {
        match request {
            Req::Installed(g) => {
                if let Ok(r) = &result {
                    let map = installed_map(r);
                    let bundled = self.bundled.clone();
                    if let Some(c) = self.catalog_mut(g) {
                        c.installed = map;
                        c.installed_known = true;
                        // Read again after an install or a removal: the offers follow at once.
                        if !c.reading {
                            c.all = all_offers(&c.listings, &c.installed, &bundled);
                        }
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
                        c.repos = on.clone();
                        c.none_on = on.is_empty();
                        c.queue = on;
                        // None on: what is installed still lists.
                        self.read_next(g);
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
                Err(e) => {
                    if let Some(b) = &mut self.update_batch {
                        b.failed.push(format!("{}: {}", ctx.id, e.message));
                        self.update_batch_next();
                    } else {
                        self.not_installed(e.message);
                    }
                }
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
            Req::Removal(item) => self.removal_reply(item, result),
            Req::Uninstall(item) => self.uninstall_reply(item, result),
            Req::Follow(g, item, n) => self.follow_reply(g, item, n, result),
            Req::Unused(g) => {
                if let Some(c) = self.catalog_mut(g) {
                    c.unused = match result {
                        Ok(r) => r["plugins"].as_array().into_iter().flatten().filter_map(UnusedPlugin::from_json).collect(),
                        Err(_) => Vec::new(),
                    };
                }
            }
            Req::RemoveUnused(g) => {
                self.cleaning_unused = false;
                match result {
                    Ok(r) => {
                        let list = r["plugins"].as_array().cloned().unwrap_or_default();
                        let mut removed_count = 0usize;
                        let mut reclaimed = 0u64;
                        for u in &list {
                            if u["removed"] == true {
                                removed_count += 1;
                                reclaimed = reclaimed.saturating_add(u["bytes"].as_u64().unwrap_or(0));
                            }
                        }
                        let summary = if removed_count > 0 {
                            format!(
                                "Removed {} unused {}, reclaimed {}.",
                                removed_count,
                                if removed_count == 1 { "version" } else { "versions" },
                                super::files::size_text(reclaimed)
                            )
                        } else {
                            "No unused versions were removed.".into()
                        };
                        self.want_rescan_plugins = true;
                        self.say(summary);
                        self.push(Request::Pkg(Req::Unused(g)), "plugins.removeUnused", json!({"remove": []}));
                        self.push(Request::Pkg(Req::Installed(g)), "packages.installed", json!({}));
                    }
                    Err(e) => self.say(e.message),
                }
            }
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
        if !c.reading || c.active || !c.queue.is_empty() || !c.installed_known || !c.repos_known || !scanned {
            return;
        }
        c.reading = false;
        c.all = all_offers(&c.listings, &c.installed, &bundled);
        c.status = if c.none_on { "No repository is on. Settings lists them.".into() } else if c.read.is_empty() { String::new() } else { format!("From {}.", c.read.join(", ")) };
        if !c.failed.is_empty() {
            c.status += &format!("{}Not read: {}.", if c.status.is_empty() { "" } else { " " }, c.failed.join("; "));
        }
    }

    /// The Package Manager's view `i`.
    pub(super) fn catalog_tab(&mut self, i: usize) {
        if let (Mode::Catalog(c), true) = (&mut self.mode, i < VIEWS.len()) {
            c.view = i;
        }
        self.b.reset_cursor();
    }

    /// The offer shown at row `at` of the list.
    pub(super) fn offer_at(&self, at: usize) -> Option<Offer> {
        match &self.mode {
            Mode::Catalog(c) => c.shown().get(at).map(|o| (*o).clone()),
            _ => None,
        }
    }

    /// The offer the detail panel shows: the one under the cursor, or the one last under it while the cursor is elsewhere.
    pub(super) fn offer_shown(&self) -> Option<Offer> {
        if let Some(at) = self.b.cursor.at {
            return self.offer_at(at);
        }
        let Mode::Catalog(c) = &self.mode else { return None };
        let (source, id) = c.chosen.as_ref()?;
        c.shown().into_iter().find(|o| &o.source == source && &o.package.id == id).cloned()
    }

    /// The row under the cursor kept as the one chosen.
    pub(super) fn keep_chosen(&mut self) {
        let at = self.b.cursor.at;
        if let (Mode::Catalog(c), Some(at)) = (&mut self.mode, at) {
            c.chosen = c.shown().get(at).map(|o| (o.source.clone(), o.package.id.clone()));
        }
    }

    /// A row pressed (the dial's press, or the panel's button): its primary action, asked about first.
    pub(super) fn catalog_press(&mut self, at: usize) {
        if let Some(o) = self.offer_at(at) {
            self.catalog_action(o);
        }
    }

    /// The primary action of a package: Install, Update or the repository's build after a question; Uninstall asks what
    /// removing it means first (removal.rs).
    pub(super) fn catalog_action(&mut self, o: Offer) {
        let clean = crate::apps::prompt::clean;
        match action_of(&o) {
            Some("Uninstall") => self.removal_start(super::removal::Item::of(&o)),
            Some("Install the repository's build") => {
                // Over a different build only when the user says so, having seen both.
                self.notice = Some(("Install the repository's build?".into(), catalog::replace_question(&o), vec!["Install the repository's build".into(), "Cancel".into()]));
                self.notice_for = Some(NoticeFor::Replace(Box::new(o)));
            }
            Some(which) => {
                let mut message = String::new();
                if !o.repository.is_empty() {
                    message += &format!("It is offered by {}. ", clean(&o.repository));
                }
                if o.version.size > 0 {
                    message += &format!("It is {}. ", super::files::size_text(o.version.size));
                }
                let title = format!("{which} {} {}?", clean(o.title()), clean(&o.version.version));
                self.notice = Some((title, message.trim_end().to_string(), vec![which.into(), "Cancel".into()]));
                self.notice_for = Some(NoticeFor::InstallOffer(Box::new(o)));
            }
            None => {}
        }
    }

    /// The question before an install or update, answered.
    pub(super) fn install_answer(&mut self, o: Offer, choice: Option<usize>) {
        if choice == Some(0) {
            let ctx = Ctx { source: o.source.clone(), id: o.package.id.clone(), version: o.version.version.clone(), publisher: o.package.publisher.clone(), publisher_key: o.package.publisher_key.clone(), replace: false, accept: false, locked: Value::Null, grant: Value::Null, optional: o.optional() };
            self.install_package(ctx);
        }
    }

    /// The bar's Parts...: the optional parts of the package shown, each ticked when here or chosen for its install.
    pub(super) fn parts_menu(&mut self) {
        let Some(o) = self.offer_shown() else { return };
        let items = o.version.parts.iter().enumerate().map(|(i, q)| crate::menu::Item::ticked(o.part_name(q), i, q.ticked || o.has_part(&q.id))).collect();
        self.menu = Some((format!("Parts of {}", crate::apps::prompt::clean(o.title())), items));
        self.menu_for = Some(MenuFor::Parts(Box::new(o)));
    }

    /// An optional part chosen in the Parts menu (RFC 0050): one installed is removed once the user says so
    /// (`packages.removePart`); another is chosen for the install or update offered, or added to the package installed
    /// (`packages.addPart`).
    pub(super) fn part_chosen(&mut self, o: Offer, i: usize) {
        let Some(part) = o.version.parts.get(i) else { return };
        if o.has_part(&part.id) {
            let name = o.part_name(part);
            self.notice = Some((format!("Remove {name}?"), format!("Its Sounds and Performances are removed. Your own copies stay, and the rest of {} is not touched.", crate::apps::prompt::clean(o.title())), vec!["Remove".into(), "Cancel".into()]));
            self.notice_for = Some(NoticeFor::RemovePart(o.package.id.clone(), part.id.clone(), name));
        } else if o.to_install() {
            // Kept in the listing, so the install the panel offers takes it.
            let id = part.id.clone();
            if let Mode::Catalog(c) = &mut self.mode {
                for q in c.all.iter_mut().filter(|x| x.package.id == o.package.id).flat_map(|x| x.version.parts.iter_mut()).filter(|q| q.id == id) {
                    q.ticked = !q.ticked;
                }
            }
        } else if o.installable {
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
                self.want_rescan_plugins = true;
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
            if let Some(b) = &self.update_batch {
                self.say(format!("Updating {} of {}… {text}", b.current, b.total));
            } else {
                self.say(format!("Installing {what}... {text}"));
            }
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
                if let Some(b) = &mut self.update_batch {
                    b.failed.push(format!("{}: {}", ctx.id, e.message));
                    self.update_batch_next();
                } else {
                    self.not_installed(e.message.clone());
                }
                return false;
            }
        };
        match install_ended(&state, &ctx) {
            Ended::Running => {
                self.progress(&format!("{} {}", ctx.id, ctx.version), job, &state);
                self.push_after(Duration::from_millis(100), Request::Pkg(Req::InstallPoll(ctx, job)), "packages.job", json!({"job": job}));
            }
            Ended::Canceled => {
                if self.update_batch.take().is_some() {
                    self.refresh_after_job();
                }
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
                if let Some(b) = &mut self.update_batch {
                    b.failed.push(format!("{}: {error}", ctx.id));
                    self.update_batch_next();
                } else {
                    self.say("");
                    self.alert("Not installed", &error);
                    self.missing_next(false);
                }
            }
            Ended::Done(said) => {
                #[cfg(feature = "widgets")]
                crate::widgets::installed(); // its widgets are checked (RFC 0051)
                self.want_rescan_plugins = true;
                if let Some(b) = &mut self.update_batch {
                    b.succeeded += 1;
                    self.update_batch_next();
                } else {
                    self.say(said);
                    self.refresh_after_job(); // its items, listed again
                    self.missing_next(true);
                    self.catalog_just_installed = Some(ctx.id.clone());
                    self.push(Request::Compat, "plugins.compatibilityReport", json!({"open": false}));
                }
            }
        }
        false
    }

    /// The answer to the question for code this device does not trust.
    pub(super) fn code_answer(&mut self, ctx: Ctx, q: CodeQuestion, choice: Option<usize>) {
        let Some(chosen) = choice else {
            if let Some(b) = &mut self.update_batch {
                b.failed.push(format!("{}: untrusted code declined", ctx.id));
                self.update_batch_next();
                return;
            }
            return self.missing_next(false);
        };
        if Some(chosen) == q.anyway {
            return self.install_package(Ctx { accept: true, ..ctx });
        }
        if Some(chosen) != q.trust {
            if let Some(b) = &mut self.update_batch {
                b.failed.push(format!("{}: untrusted code declined", ctx.id));
                self.update_batch_next();
                return;
            }
            return self.missing_next(false);
        }
        // Trust the key for plugins, beside whatever else it is trusted for, then try again.
        self.push(Request::Pkg(Req::TrustList(ctx, q.keys.clone())), "trust.list", json!({}));
    }

    /// An install that ended before its job did: said, and nothing after it installed.
    fn not_installed(&mut self, why: String) {
        if self.update_batch.is_some() {
            self.trusting_left = 0;
            self.update_batch_fail(why);
            return;
        }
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
        if self.trusting_left == 0 {
            return;
        }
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

/// The newest version installed of each package (`packages.installed`), by ID.
pub fn installed_map(r: &Value) -> BTreeMap<String, InstalledPackage> {
    let mut m: BTreeMap<String, InstalledPackage> = BTreeMap::new();
    for p in r["packages"].as_array().into_iter().flatten().map(InstalledPackage::from_json) {
        match m.get(&p.id) {
            Some(have) if !catalog::older(&have.version, &p.version) => {}
            _ => {
                m.insert(p.id.clone(), p);
            }
        }
    }
    m
}

/// What the repositories offer, then what is installed that none of them offers.
fn all_offers(listings: &[(String, Listing)], installed: &BTreeMap<String, InstalledPackage>, bundled: &BTreeMap<String, String>) -> Vec<Offer> {
    let mut all = offers(listings, installed, bundled);
    let only = catalog::installed_only(&all, installed);
    all.extend(only);
    all
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::install::Held;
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

    /// The offer as a repository lists it, installed at `here` (with an update when `here` is older).
    fn at(o: Offer, repo: &str, here: Option<&str>) -> Offer {
        let update = here.is_some_and(|h| catalog::older(h, &o.version.version));
        Offer { repository: repo.into(), source: format!("https://{repo}"), installable: true, installed: here.map(String::from), update, ..o }
    }

    fn catalog(all: Vec<Offer>) -> Catalog {
        let mut c = Catalog::new(AVAILABLE, 1);
        c.reading = false;
        c.repos = vec![Repo { address: "https://Official".into(), name: "Official".into() }, Repo { address: "https://Community".into(), name: "Community".into() }];
        c.all = all;
        c
    }

    fn ids(c: &Catalog) -> Vec<&str> {
        c.shown().iter().map(|o| o.package.id.as_str()).collect()
    }

    fn sample() -> Catalog {
        catalog(vec![
            at(offer("organ", "Baroque Organ", "sound", "Pipes", &["organ", "acoustic"]), "Official", None),
            at(offer("rhodes", "Rhodes", "sound", "Keys", &["keys"]), "Official", Some("1.0")),
            at(offer("brass", "FM Brass", "performance", "Brass", &["synth"]), "Official", Some("0.9")),
            at(offer("reverb", "Reverb", "plugin", "Halls", &["effects"]), "Community", Some("1.0")),
            at(offer("bass", "Sub Bass", "sound", "Subs", &["synth"]), "Community", None),
        ])
    }

    #[test]
    fn each_view_lists_what_it_names() {
        let mut c = sample();
        assert_eq!(ids(&c), ["organ", "rhodes", "brass", "reverb", "bass"], "Available is everything the repositories offer, installed or not");
        c.view = INSTALLED;
        assert_eq!(ids(&c), ["rhodes", "brass", "reverb"]);
        c.view = UPDATES;
        assert_eq!(ids(&c), ["brass"]);
        assert_eq!(c.tab_names(), ["Available", "Installed", "Updates (1)"], "Updates says how many");
        c.all.retain(|o| !o.update);
        assert_eq!(c.tab_names(), ["Available", "Installed", "Updates"], "none: no count");
    }

    #[test]
    fn the_repository_tag_and_search_narrow_together() {
        let mut c = sample();
        c.repo = "Community".into();
        assert_eq!(ids(&c), ["reverb", "bass"]);
        assert_eq!(c.repo_counts(), [(String::new(), 5), ("Official".into(), 3), ("Community".into(), 2)], "the sidebar counts every repository of the view");
        c.repo.clear();
        c.tag = "synth".into();
        assert_eq!(ids(&c), ["brass", "bass"], "a tag, whatever content the package holds");
        c.view = INSTALLED;
        assert_eq!(ids(&c), ["brass"], "the view and the tag together");
        c.view = AVAILABLE;
        c.search = "SUB".into();
        assert_eq!(ids(&c), ["bass"], "the search, the tag and the view together");
        c.search = "no-such-word".into();
        assert!(c.shown().is_empty());
        assert_eq!(c.empty_saying(), "Nothing here matches the search and filters.");
    }

    #[test]
    fn the_tags_are_those_of_what_the_view_lists_and_the_chosen_one_stays() {
        let mut c = sample();
        c.view = INSTALLED;
        assert_eq!(c.tags(), [("effects".to_string(), 1), ("keys".into(), 1), ("synth".into(), 1)]);
        c.tag = "organ".into();
        assert!(c.tags().contains(&("organ".to_string(), 0)), "a chosen tag the view does not hold is still offered, to let it go");
    }

    #[test]
    fn an_installed_package_shows_once_though_two_repositories_offer_it() {
        let mut c = catalog(vec![at(offer("a", "Arps", "sound", "", &[]), "Official", Some("1.0")), at(offer("a", "Arps", "sound", "", &[]), "Community", Some("1.0"))]);
        assert_eq!(ids(&c), ["a", "a"], "Available lists each repository's offer");
        c.view = INSTALLED;
        assert_eq!(ids(&c), ["a"]);
    }

    #[test]
    fn a_row_says_its_tags_publisher_version_and_status() {
        let c = sample();
        let rows = c.rows();
        assert_eq!((rows[0].label.as_str(), rows[0].detail.as_str(), rows[0].status.as_str()), ("Baroque Organ", "organ · acoustic · Quill · v1.0", "Available"));
        assert_eq!((rows[1].detail.as_str(), rows[1].status.as_str()), ("keys · Quill · v1.0", "Installed"));
        assert_eq!((rows[2].detail.as_str(), rows[2].status.as_str()), ("synth · Quill · v0.9 → 1.0", "Update"));
    }

    #[test]
    fn the_primary_action_is_install_update_or_uninstall() {
        let c = sample();
        let actions: Vec<_> = c.shown().iter().map(|o| action_of(o)).collect();
        assert_eq!(actions, [Some("Install"), Some("Uninstall"), Some("Update"), Some("Uninstall"), Some("Install")]);
        let mut o = offer("x", "X", "sound", "", &[]);
        o.installable = false;
        assert_eq!(action_of(&o), None, "what cannot be installed here offers nothing");
        let o = Offer { built_in: true, installed: Some("1.0".into()), ..offer("x", "X", "plugin", "", &[]) };
        assert_eq!(action_of(&o), None, "what comes with the app is not uninstalled");
    }

    #[test]
    fn empty_saying_is_empty_while_reading_or_listing_something() {
        let c = Catalog::new(AVAILABLE, 1);
        assert!(c.reading, "new catalogs are still reading");
        assert_eq!(c.empty_saying(), "");
        assert_eq!(sample().empty_saying(), "", "a view with something listed says nothing");
    }

    #[test]
    fn empty_saying_names_what_to_do_each_way() {
        let where_ = "Repositories are turned on and added in the Settings app, on its Package repositories page.";
        let mut c = catalog(vec![]);
        c.none_on = true;
        assert_eq!(c.empty_saying(), format!("No package repository is on. {where_}"));
        let c = catalog(vec![]);
        assert_eq!(c.empty_saying(), format!("No repository could be read: check the connection. {where_}"));
        let mut c = catalog(vec![]);
        c.read.push("Example".into());
        assert_eq!(c.empty_saying(), format!("The repositories you have on offer no packages. {where_}"));
        c.view = INSTALLED;
        assert_eq!(c.empty_saying(), "Nothing is installed from a package yet.");
        c.view = UPDATES;
        assert_eq!(c.empty_saying(), "Everything installed is up to date.");
    }

    #[test]
    fn a_packages_parts_are_listed_under_it_never_as_packages_of_their_own() {
        // RFC 0050: an installed package's init library is one of its parts; packages.installed names it in `parts`.
        let r = json!({"packages": [{"id": "org.oscairn.classical-organ", "name": "Classical Organ", "version": "1.0.0", "kind": "package", "parts": [
            {"kind": "library", "role": "required", "id": "org.oscairn.classical-organ.init", "name": "Classical Organ Init"},
            {"kind": "library", "role": "optional", "id": "org.oscairn.classical-organ.extra", "name": "Extra Stops"}]}]});
        let installed = installed_map(&r);
        let all = all_offers(&[], &installed, &BTreeMap::new());
        assert_eq!(all.iter().map(|o| o.package.id.as_str()).collect::<Vec<_>>(), ["org.oscairn.classical-organ"], "one row: the package, not its init");
        let mut c = catalog(all);
        c.view = INSTALLED;
        assert_eq!(ids(&c), ["org.oscairn.classical-organ"]);
        let text: Vec<String> = detail(c.shown()[0]).iter().map(|l| l.text.to_string()).collect();
        let parts = text.iter().position(|t| t == "Included parts").expect("the parts are under the package");
        assert_eq!(text[parts + 1..], ["✓ Classical Organ Init  ·  installed", "✓ Extra Stops  ·  installed"]);
        assert_eq!(action_of(c.shown()[0]), Some("Uninstall"), "the package is uninstalled whole, its parts with it");
    }

    #[test]
    fn an_offered_packages_parts_say_required_or_optional() {
        let mut o = at(offer("org.example.organ", "Organ", "sound", "Pipes", &[]), "Official", None);
        o.version.required = vec![Held { kind: String::new(), id: "org.example.organ.init".into(), name: "Organ Init".into(), ticked: true, part: String::new() }];
        o.version.parts = vec![Held { kind: String::new(), id: "org.example.organ.pedals".into(), name: String::new(), ticked: false, part: String::new() }];
        let text: Vec<String> = detail(&o).iter().map(|l| l.text.to_string()).collect();
        let parts = text.iter().position(|t| t == "Included parts").unwrap();
        assert_eq!(text[parts + 1..parts + 3], ["✓ Organ Init  ·  required", "+ pedals  ·  optional"]);
        assert!(!text.iter().any(|t| t.contains("another device")), "no dead download rows in the panel");
    }

    #[test]
    fn unnamed_installed_parts_show_their_kind_once_and_never_blank() {
        // #995: packages.installed includes unnamed internal parts (plugin builds, assets, licenses, type defs)
        // with empty id and name; wire kinds are "build", "assets", "licenses", "type".
        let r = json!({"packages": [{"id": "org.oscairn.sampler", "name": "Oscairn Sampler", "version": "0.15.3", "kind": "package", "parts": [
            {"kind": "library", "role": "required", "id": "org.oscairn.sampler.init", "name": "Sampler Init"},
            {"kind": "build", "role": "required", "id": "", "name": ""},
            {"kind": "build", "role": "required", "id": "", "name": "\n\u{202e}"},
            {"kind": "assets", "role": "required", "id": "", "name": ""},
            {"kind": "licenses", "role": "required", "id": "", "name": ""},
            {"kind": "type", "role": "required", "id": "", "name": ""}]}]});
        let installed = installed_map(&r);
        let mut o = at(offer("org.oscairn.sampler", "Oscairn Sampler", "plugin", "Sampler", &[]), "Oscairn", Some("0.15.3"));
        o.version.required = vec![Held { kind: String::new(), id: "org.oscairn.sampler.init".into(), name: String::new(), ticked: true, part: String::new() }];
        o.record = installed["org.oscairn.sampler"].clone();
        let text: Vec<String> = detail(&o).iter().map(|l| l.text.to_string()).collect();
        let parts = text.iter().position(|t| t == "Included parts").unwrap();
        let end = text.iter().position(|t| t == "Details").unwrap();
        assert_eq!(text[parts + 1..end], ["✓ Sampler Init  ·  required", "✓ Plugin  ·  installed", "✓ Assets  ·  installed"]);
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
}

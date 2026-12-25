// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finding missing plugins (RFC 0031, steps 11 and 12): which package of a repository this device uses brings a plugin
//! version, by its exact ID, and only one it can be shown to be: the build a Performance locked, or its publisher's.

use super::packages_install::{read_repository, JobStart, PackageJobError, RootKeys, OSCAIRN_VERSION};
use super::packages_read::{read_recorded, stored_plugin, RECORDED_MUTEX};
use super::performance::lv2_path;
use super::Session;
use crate::files::packages::{self, Lists, Repository};
use crate::files::repository::{self, Index, PluginOffer, Seen};
use crate::files::versions::PluginVersion;
use crate::files::data_home;
use oscairn_package::rules::platform;
use oscairn_package::signing::key_id;
use std::collections::{BTreeSet, HashMap, HashSet};

/// The most plugins one lookup takes (RFC 0031), and the packages offered for one of them.
pub const MAX_WANTED: usize = 4096;
const MAX_CANDIDATES: usize = 4;

/// A plugin version a Performance needs; `sha256` is its locked build for this platform, or empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct WantedPlugin {
    pub format: String,
    pub id: String,
    pub version: String,
    pub sha256: String,
}

/// A package version that brings it. `checked` says why it may be offered: "publisher" (the installed copy's), or
/// "digest" (`packages.install`'s `locked` refuses it unless it holds the locked build).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub repository: String,
    pub repository_name: String,
    pub package: String,
    pub version: String,
    pub yanked: String,
    pub publisher: String,
    pub publisher_key: String,
    pub size: u64,
    pub installed: u64,
    pub checked: &'static str,
}

/// What the lookup found of one plugin. `status`: installed, available, newer, unavailable, notFound or notRead; for
/// unavailable `reason` is platform, system, withdrawn or publisher. `detail` is the newer version, the Oscairn version
/// needed, the withdrawal's reason, or the repository that has another publisher's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub plugin: WantedPlugin,
    pub status: &'static str,
    pub reason: &'static str,
    pub detail: String,
    pub candidates: Vec<Candidate>,
}

/// A repository looked in: `read` when an index of it was there to look in, `error` why a refresh failed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LookedIn {
    pub address: String,
    pub name: String,
    pub read: bool,
    pub serial: u64,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lookup {
    pub plugins: Vec<Found>,
    pub repositories: Vec<LookedIn>,
}

/// What is installed: each plugin's publishers (key IDs) and the repositories its copies came from.
type Copies = HashMap<(String, String), (HashSet<String>, HashSet<String>)>;

fn installed_copies() -> Result<Copies, String> {
    let _lock = RECORDED_MUTEX.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = Copies::new();
    for r in read_recorded()?.0 {
        // A record of another build than the one stored says nothing about who made what is here.
        if r.package.other_build {
            continue;
        }
        for (format, id, version) in &r.plugins {
            if stored_plugin(format, id, version)?.is_some() {
                let (signers, from) = out.entry((format.clone(), id.clone())).or_default();
                signers.extend(r.package.signers.iter().cloned());
                from.insert(packages::address_of(&r.package.repository));
            }
        }
    }
    Ok(out)
}

struct Read {
    at: Repository,
    index: Index,
    lists: Lists,
}

type Offer<'a> = (&'a Read, &'a repository::Package, &'a repository::Version, &'a PluginOffer);

/// Why a release that brings the plugin is not offered, or None. The later ones came closer to being offered.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Not {
    Publisher,
    Withdrawn,
    Platform,
    System,
}

impl Not {
    fn code(self) -> &'static str {
        match self {
            Not::Publisher => "publisher",
            Not::Withdrawn => "withdrawn",
            Not::Platform => "platform",
            Not::System => "system",
        }
    }
}

/// How a release that brings the plugin may be offered (`Candidate::checked`), or why it is not.
fn judge(w: &WantedPlugin, (r, p, v, offer): Offer, copies: &Copies, revoked: &HashSet<String>, here: &str) -> Result<&'static str, (Not, String)> {
    let signers = std::slice::from_ref(&p.publisher_key);
    let builds: Vec<String> = Some(&w.sha256).filter(|s| !s.is_empty()).cloned().into_iter().collect();
    let withdrawn = packages::withdrawal(&r.lists, &p.id, &v.version, signers, &builds);
    let same_publisher = copies.get(&(w.format.clone(), w.id.clone())).is_some_and(|c| c.0.contains(&p.publisher_key));
    let checked = match (same_publisher, w.sha256.is_empty()) {
        (true, _) => "publisher",
        (false, false) => "digest",
        (false, true) => return Err((Not::Publisher, r.at.name.clone())),
    };
    if !withdrawn.reason.is_empty() {
        return Err((Not::Withdrawn, withdrawn.reason));
    }
    if revoked.contains(&p.publisher_key) {
        return Err((Not::Withdrawn, "its publisher's key is revoked on this device".to_owned()));
    }
    if !offer.platforms.iter().any(|x| x == here) {
        return Err((Not::Platform, String::new()));
    }
    if !repository::incompatible(v, OSCAIRN_VERSION, here).is_empty() {
        let system = !v.needs.is_empty() && repository::older(OSCAIRN_VERSION, &v.needs);
        return Err(if system { (Not::System, v.needs.clone()) } else { (Not::Platform, String::new()) });
    }
    Ok(checked)
}

/// Looks each plugin up in the indexes read, in one pass over them: exact bytes of format, ID and version only.
fn find(wanted: Vec<WantedPlugin>, read: &[Read], all_read: bool, copies: &Copies, revoked: &HashSet<String>) -> Result<Vec<Found>, String> {
    let here = platform();
    // Each plugin's newest version, and the releases that bring a wanted one.
    let mut newest: HashMap<(&str, &str), &str> = wanted.iter().map(|w| ((w.format.as_str(), w.id.as_str()), "")).collect();
    let mut offers: HashMap<(&str, &str, &str), Vec<Offer>> = wanted.iter().map(|w| ((w.format.as_str(), w.id.as_str(), w.version.as_str()), Vec::new())).collect();
    for r in read {
        for p in &r.index.packages {
            for v in &p.versions {
                for o in &v.plugins {
                    let Some(top) = newest.get_mut(&(o.format.as_str(), o.id.as_str())) else { continue };
                    if v.yanked.is_empty()
                        && (top.is_empty() || repository::older(top, &o.version))
                        && packages::withdrawal(&r.lists, &p.id, &v.version, std::slice::from_ref(&p.publisher_key), &[]).reason.is_empty()
                    {
                        *top = &o.version;
                    }
                    if let Some(list) = offers.get_mut(&(o.format.as_str(), o.id.as_str(), o.version.as_str())) {
                        list.push((r, p, v, o));
                    }
                }
            }
        }
    }
    let mut out = Vec::with_capacity(wanted.len());
    for w in &wanted {
        let mut found = Found { plugin: w.clone(), status: if all_read { "notFound" } else { "notRead" }, ..Found::default() };
        if stored_plugin(&w.format, &w.id, &w.version)?.is_some() {
            found.status = "installed";
            out.push(found);
            continue;
        }
        let mut best: Vec<(Offer, &'static str)> = Vec::new();
        let mut not: Option<(Not, String)> = None;
        for &offer in offers.get(&(w.format.as_str(), w.id.as_str(), w.version.as_str())).into_iter().flatten() {
            let (_, p, v, _) = offer;
            match judge(w, offer, copies, revoked, &here) {
                Err(why) => {
                    if not.as_ref().is_none_or(|n| n.0 < why.0) {
                        not = Some(why);
                    }
                }
                // One release of a package (they come together): one not yanked before one that is, then the newest.
                Ok(checked) => match best.last_mut().filter(|b| std::ptr::eq(b.0 .1, p)) {
                    Some(b) => {
                        let (new, old) = (v.yanked.is_empty(), b.0 .2.yanked.is_empty());
                        if (new && !old) || (new == old && repository::older(&b.0 .2.version, &v.version)) {
                            *b = (offer, checked);
                        }
                    }
                    None => best.push((offer, checked)),
                },
            }
        }
        let top = newest.get(&(w.format.as_str(), w.id.as_str())).copied().unwrap_or_default();
        if !best.is_empty() {
            let from = copies.get(&(w.format.clone(), w.id.clone())).map(|c| &c.1);
            best.sort_by_key(|((r, _, v, _), _)| (!v.yanked.is_empty(), !from.is_some_and(|f| f.contains(&r.at.address))));
            best.truncate(MAX_CANDIDATES);
            found.status = "available";
            found.candidates = best
                .into_iter()
                .map(|((r, p, v, _), checked)| Candidate {
                    repository: r.at.address.clone(),
                    repository_name: r.at.name.clone(),
                    package: p.id.clone(),
                    version: v.version.clone(),
                    yanked: v.yanked.clone(),
                    publisher: p.publisher_name.clone(),
                    publisher_key: p.publisher_key.clone(),
                    size: v.size,
                    installed: v.installed,
                    checked,
                })
                .collect();
        } else if let Some((why, detail)) = not {
            (found.status, found.reason, found.detail) = ("unavailable", why.code(), detail);
        } else if !top.is_empty() && repository::older(&w.version, top) {
            (found.status, found.detail) = ("newer", top.to_owned());
        }
        out.push(found);
    }
    Ok(out)
}

impl Session {
    /// The open Performance's nodes whose plugin is not here, each with the version it was saved with.
    pub(super) fn absent_plugins(&self) -> Vec<(u32, PluginVersion)> {
        let mut out = Vec::new();
        for node in self.nodes.keys() {
            let Some(host) = self.graph.node(*node).map(|n| n.host.clone()) else { continue };
            let why = host.failure();
            let (id, version, path) = host.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned()));
            // The stand-in's own words (load.rs): one that refused its state, or whose worker failed, is here.
            if !why.starts_with(&format!("{id} {version} is not here (")) || ![&id, &version].iter().all(|t| repository::plugin_token(t)) {
                continue;
            }
            let format = if lv2_path(&path) { "lv2" } else { "clap" };
            out.push((*node, PluginVersion { format: format.to_owned(), id, version }));
        }
        out
    }

    /// The open Performance's plugins that are not here, each with its locked build for this platform.
    fn missing_plugins(&self) -> Vec<WantedPlugin> {
        let here = platform();
        let mut out = BTreeSet::new();
        for (_, PluginVersion { format, id, version }) in self.absent_plugins() {
            let locked = self.performance.lock.iter().find(|l| l.format == format && l.id == id && l.version == version && l.platform == here);
            let sha256 = locked.map(|l| l.sha256.clone()).unwrap_or_default();
            out.insert(WantedPlugin { format, id, version, sha256 });
        }
        out.into_iter().take(MAX_WANTED).collect()
    }

    /// `packages.lookup`: a job that finds the plugins, or the open Performance's missing ones, in the repositories this
    /// device uses, as last read; `refresh` reads each again first. It installs nothing.
    pub fn lookup_plugins(&mut self, plugins: Option<Vec<WantedPlugin>>, refresh: bool) -> Result<u64, PackageJobError> {
        let JobStart { trusted, revoked, known } = self.job_start()?;
        let kept = data_home().map_err(PackageJobError::Failed)?.join("Repositories");
        let wanted = plugins.unwrap_or_else(|| self.missing_plugins());
        Ok(self.start_job(move |out, cancel| {
            let official = packages::official().key;
            let official_name = known.first().map(|r| r.name.clone()).unwrap_or_default();
            let mut read: Vec<Read> = Vec::new();
            for at in known.iter().filter(|r| r.enabled).cloned() {
                let mut looked = LookedIn { address: at.address.clone(), name: at.name.clone(), ..LookedIn::default() };
                let mut index = None;
                if refresh {
                    let keys = RootKeys { trusted: trusted.clone(), revoked: revoked.clone(), expected: vec![at.key.clone()] };
                    match read_repository(&at.address, &cancel, &keys, &known, &mut Seen::default()) {
                        Ok((_, i)) => index = Some(i),
                        Err(e) => looked.error = e,
                    }
                }
                // An index whose root key is no longer trusted for repositories is not looked in.
                if index.is_none() && trusted.contains(&at.key) && !revoked.contains(&at.key) {
                    let seen = {
                        let _lock = packages::lock();
                        packages::read_known()?.seen.remove(&at.key).unwrap_or_default()
                    };
                    match repository::open_kept(&kept, &at.key, &seen) {
                        Ok(i) => index = i,
                        Err(e) if looked.error.is_empty() => looked.error = e,
                        Err(_) => {}
                    }
                }
                if let Some(index) = index {
                    (looked.read, looked.serial) = (true, index.serial);
                    // The same repository at a second address offers nothing more.
                    if !read.iter().any(|r| r.index.root_key == index.root_key && r.index.repository == index.repository) {
                        let lists = Lists {
                            own: packages::kept_revocations(&at.key)?,
                            official: if at.key == official { Vec::new() } else { packages::kept_revocations(&official)? },
                            own_name: at.name.clone(),
                            official_name: official_name.clone(),
                        };
                        read.push(Read { at, index, lists });
                    }
                }
                out.lookup.get_or_insert_default().repositories.push(looked);
            }
            let revoked: HashSet<String> = revoked.iter().map(|k| key_id(k)).collect();
            let lookup = out.lookup.get_or_insert_default();
            let all_read = lookup.repositories.iter().all(|r| r.read);
            lookup.plugins = find(wanted, &read, all_read, &installed_copies()?, &revoked)?;
            Ok(())
        }))
    }
}

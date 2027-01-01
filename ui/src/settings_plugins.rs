// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Plugins page (ui/SETTINGS-APP.md P6, #893, RFC 0043): the plugin versions sounds here were saved
//! with that are not installed, or that a newer installed version opens. `plugins.compatibilityReport` is read once when
//! the page is shown and after each change, never on a timer.
//!
//! Three levels, each a list the dial walks and a press acts on, Back going up one: the versions, each with how many sounds
//! name it and whether the newer version sounds the same; what can be done about one (Upgrade all, Review & pick, install
//! the missing version, and for each read-only library the newer version switched on or off, or an update looked for); and
//! the sounds one by one, each a switch. What the publisher says may sound different is on the panel and in the question
//! before anything changes. An upgrade is `plugins.upgradeItems`, its job asked about every 100 ms (`versions.job`).

use crate::apps::prompt::shown;
use crate::client::Error;
use crate::library::missing::offered;
use crate::library::InstallCtx;
use crate::settings_app::{choice, failed, faint, head, row, said, switch, Ctx, Go, Page, Step as Any};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(100);
/// Text of a plugin or a sound as a line shows it, at most this long; what a publisher says of a version, at most 1,000 bytes.
const LONGEST: usize = 160;
const LONGEST_NOTE: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// plugins.compatibilityReport.
    Report,
    /// plugins.removeUnused with {"remove": []} (dry-run list of unused older versions, #1037).
    Unused,
    /// plugins.removeUnused with the listed unused versions (#1037).
    RemoveUnused,
    /// plugins.upgradeItems, of this version.
    Upgrade(Key),
    /// versions.job of that upgrade.
    Job(Key, u64),
    /// packages.lookup of a version not here, then packages.job of it.
    Lookup(Key),
    LookupJob(Key, u64),
}

/// An unused older plugin version returned by `plugins.removeUnused` dry-run (#1037).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnusedVersion {
    pub format: String,
    pub id: String,
    pub version: String,
    pub name: String,
    pub bytes: u64,
}

impl UnusedVersion {
    pub fn from_json(v: &Value) -> Option<UnusedVersion> {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let format = text("format");
        let id = text("id");
        let version = text("version");
        if format.is_empty() || id.is_empty() || version.is_empty() {
            return None;
        }
        Some(UnusedVersion { format, id, version, name: shown(&text("name"), LONGEST), bytes: v["bytes"].as_u64().unwrap_or(0) })
    }
}

/// A plugin version: its format, ID and version.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    format: String,
    id: String,
    version: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Sound {
    id: String,
    name: String,
    kind: &'static str,
    read_only: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Library {
    id: String,
    name: String,
    items: u64,
    using: String,
}

/// One version sounds were saved with, as the report has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    key: Key,
    name: String,
    /// Not installed here.
    absent: bool,
    /// The newer installed version that opens its state, or empty.
    to: String,
    /// What that version may sound different in; empty: the same sound.
    changes: String,
    /// The version that plays these sounds on its own meanwhile, or empty.
    automatic: String,
    sounds: Vec<Sound>,
    libraries: Vec<Library>,
}

impl Group {
    pub fn from_json(v: &Value) -> Group {
        let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
        Group {
            key: Key { format: text(v, "format"), id: text(v, "id"), version: text(v, "version") },
            name: shown(&text(v, "name"), LONGEST),
            absent: v["status"] != "outdated",
            to: text(v, "to"),
            changes: shown(&text(v, "soundChanges"), LONGEST_NOTE),
            automatic: text(v, "automatic"),
            sounds: list("items")
                .iter()
                .map(|i| Sound {
                    id: text(i, "id"),
                    name: Some(shown(&text(i, "name"), LONGEST)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled".into()),
                    kind: if i["kind"] == "sound" { "Sound" } else { "Performance" },
                    read_only: i["readOnly"] == true,
                })
                .collect(),
            libraries: list("libraries").iter().map(|l| Library { id: text(l, "id"), name: shown(&text(l, "name"), LONGEST), items: l["items"].as_u64().unwrap_or(0), using: text(l, "using") }).collect(),
        }
    }

    /// The sounds left at an older version than one that opens them, for the player to look at: those that play on their own
    /// at the newer version, sounding the same, are not.
    pub fn left_behind(&self) -> bool {
        !self.to.is_empty() && self.automatic.is_empty()
    }

    /// The same version, with the same newer one for it.
    pub fn same_step(&self, other: &Group) -> bool {
        self.key == other.key && self.to == other.to
    }

    /// "NAME 1: 3 sounds. Version 2 sounds the same." for the question after an update.
    pub fn sentence(&self) -> String {
        let how = if self.changes.is_empty() { "sounds the same.".to_string() } else { format!("may sound different: {}", self.changes) };
        format!("{} {}: {}. Version {} {how}", self.name, self.key.version, plural(self.sounds.len()), self.to)
    }

    fn own(&self) -> impl Iterator<Item = &Sound> {
        self.sounds.iter().filter(|s| !s.read_only)
    }

    /// "Sound unchanged", or what the publisher says of the newer version.
    fn note(&self) -> String {
        match self.changes.is_empty() {
            true => "Sound unchanged".into(),
            false => format!("May sound different: {}", self.changes),
        }
    }

    fn value(&self) -> String {
        let n = self.sounds.len();
        let state = match (self.to.is_empty(), self.changes.is_empty()) {
            (true, _) if !self.automatic.is_empty() => format!("Plays on {}", self.automatic),
            (true, _) => "Not installed".to_string(),
            (false, true) => "Sound unchanged".into(),
            (false, false) => "May sound different".into(),
        };
        format!("{n}  ·  {state}")
    }

    /// The version's state in a sentence.
    fn state(&self) -> String {
        let (v, to) = (&self.key.version, &self.to);
        match (self.absent, self.automatic.is_empty(), to.is_empty()) {
            (false, ..) => format!("Version {v} is installed, and so is the newer {to}, which opens these sounds."),
            (true, false, _) => format!("Version {v} is not installed. Version {} plays these sounds in its place.", self.automatic),
            (true, true, false) => format!("Version {v} is not installed, so these sounds are silent until they are upgraded to {to} or {v} is installed."),
            (true, true, true) => format!("Version {v} is not installed, and no installed version says it opens these sounds. They are silent until it is."),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Level {
    #[default]
    Versions,
    Actions(Key),
    /// The sounds one by one, and those switched off.
    Pick(Key, BTreeSet<String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    All,
    Pick,
    Install,
    Library(usize),
    Update(usize),
    Prune,
}

/// The question open, which its answer goes on with.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Upgrade(Key, Value),
    Install(InstallCtx, String),
}

#[derive(Default)]
pub struct Plugins {
    /// None until the first report has answered.
    groups: Option<Vec<Group>>,
    /// Unused older plugin versions that can be reclaimed (`plugins.removeUnused` dry-run, #1037).
    unused: Vec<UnusedVersion>,
    unreadable: Vec<String>,
    error: String,
    level: Level,
    /// The old version is removed once nothing uses it.
    prune: bool,
    asking: Option<Ask>,
    /// What runs, said calmly: an upgrade, or a version looked for. Nothing else starts meanwhile.
    progress: String,
    /// What the last change came to, and what of it was not done.
    said: String,
    refused: Vec<String>,
}

fn plural(n: usize) -> String {
    format!("{n} sound{}", if n == 1 { "" } else { "s" })
}

impl Plugins {
    fn groups(&self) -> &[Group] {
        self.groups.as_deref().unwrap_or_default()
    }

    fn key(&self) -> Option<&Key> {
        match &self.level {
            Level::Versions => None,
            Level::Actions(k) | Level::Pick(k, _) => Some(k),
        }
    }

    fn group(&self) -> Option<&Group> {
        self.key().and_then(|k| self.groups().iter().find(|g| g.key == *k))
    }

    fn actions(g: &Group) -> Vec<Act> {
        let mut out = vec![];
        if !g.to.is_empty() && g.own().next().is_some() {
            out.extend([Act::All, Act::Pick]);
        }
        if g.absent {
            out.push(Act::Install);
        }
        for (i, l) in g.libraries.iter().enumerate() {
            // One that plays there already, sounding the same, needs no choice.
            if !l.using.is_empty() || (!g.to.is_empty() && g.to != g.automatic) {
                out.push(Act::Library(i));
            }
            out.push(Act::Update(i));
        }
        if !g.absent && !g.to.is_empty() {
            out.push(Act::Prune);
        }
        out
    }

    fn read(&mut self, c: &mut Ctx) {
        self.error.clear();
        c.ask(Any::Plugins(Step::Report), "plugins.compatibilityReport", json!({}));
        c.ask(Any::Plugins(Step::Unused), "plugins.removeUnused", json!({"remove": []}));
    }

    fn unused_bytes(&self) -> u64 {
        self.unused.iter().fold(0u64, |acc, u| acc.saturating_add(u.bytes))
    }

    fn cleanup_unused(&mut self, c: &mut Ctx) {
        if self.unused.is_empty() {
            return;
        }
        let remove: Vec<Value> = self.unused.iter().map(|u| json!({"format": u.format, "id": u.id, "version": u.version})).collect();
        self.said.clear();
        self.refused.clear();
        self.progress = "Cleaning up unused versions...".into();
        c.ask(Any::Plugins(Step::RemoveUnused), "plugins.removeUnused", json!({"remove": remove}));
    }

    /// The question before an upgrade: how many sounds, and what the publisher says of the newer version.
    fn ask(&mut self, title: String, params: Value, c: &mut Ctx) {
        let Some(g) = self.group() else { return };
        let mut all = json!({"format": g.key.format, "pluginId": g.key.id, "fromVersion": g.key.version, "toVersion": g.to});
        for (k, v) in params.as_object().into_iter().flatten() {
            all[k] = v.clone();
        }
        let mut message = match g.changes.is_empty() {
            true => "Its publisher says it sounds the same.".to_string(),
            false => format!("Its publisher says it may sound different: {}", g.changes),
        };
        if self.prune && !g.absent {
            all["prune"] = json!(true);
            message += &format!(" Version {} is removed once nothing uses it.", g.key.version);
        }
        let yes = if all["libraries"].is_array() { "Use it" } else { "Upgrade" };
        c.notice = Some((title, message, vec![yes.into(), "Cancel".into()]));
        self.asking = Some(Ask::Upgrade(g.key.clone(), all));
    }

    fn start(&mut self, key: Key, params: Value, c: &mut Ctx) {
        self.said.clear();
        self.refused.clear();
        self.progress = "Upgrading...".into();
        c.ask(Any::Plugins(Step::Upgrade(key)), "plugins.upgradeItems", params);
    }

    fn stopped(&mut self, why: &str) {
        self.progress.clear();
        self.refused = vec![shown(why, LONGEST_NOTE)];
    }

    /// What an upgrade came to: how many sounds moved, those that did not and why, and what became of the old version.
    fn finished(&mut self, key: &Key, job: &Value, c: &mut Ctx) {
        self.progress.clear();
        let items = job["items"].as_array().cloned().unwrap_or_default();
        let moved = items.iter().filter(|i| i["status"] == "moved").count();
        self.said = if items.is_empty() { "Done.".into() } else { format!("{} upgraded.", plural(moved)) };
        for i in items.iter().filter(|i| i["status"] != "moved") {
            let why = match i["status"].as_str() {
                Some("savedSince") => "it was saved meanwhile; upgrade it again",
                Some("locked") => "it is read-only; copy it first",
                _ => i["reason"].as_str().filter(|r| !r.is_empty()).unwrap_or("it was not changed"),
            };
            let name = i["name"].as_str().filter(|n| !n.is_empty()).or(i["id"].as_str()).unwrap_or_default();
            self.refused.push(shown(&format!("{name}: {why}"), LONGEST_NOTE));
        }
        if let Some(e) = job["error"].as_str().filter(|e| !e.is_empty()) {
            self.refused.push(shown(e, LONGEST_NOTE));
        }
        if job["pruned"]["removed"] == true {
            self.said += &format!(" Version {} was removed.", key.version);
        } else if let Some(k) = job["pruned"]["keptBy"].get(0) {
            let name = k["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("your choice to keep it");
            self.said += &shown(&format!(" Version {} stays: {name}.", key.version), LONGEST);
        }
        self.read(c);
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match (step, result) {
            (Step::Report, Ok(r)) => {
                self.groups = Some(r["plugins"].as_array().into_iter().flatten().map(Group::from_json).collect());
                self.unreadable = r["unreadable"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|s| shown(s, LONGEST)).collect();
                // Nothing left to do about the version shown: back to the list.
                if self.key().is_some() && self.group().is_none() {
                    self.level = Level::Versions;
                    c.level = Some(Some(0));
                }
            }
            (Step::Report, Err(e)) => self.error = e.message,
            (Step::Unused, Ok(r)) => {
                self.unused = r["plugins"].as_array().into_iter().flatten().filter_map(UnusedVersion::from_json).collect();
            }
            (Step::Unused, Err(_)) => {
                self.unused.clear();
            }
            (Step::RemoveUnused, Ok(r)) => {
                self.progress.clear();
                let list = r["plugins"].as_array().cloned().unwrap_or_default();
                let mut removed_count = 0usize;
                let mut reclaimed = 0u64;
                for u in &list {
                    if u["removed"] == true {
                        removed_count += 1;
                        reclaimed = reclaimed.saturating_add(u["bytes"].as_u64().unwrap_or(0));
                    } else if let Some(k) = u["keptBy"].get(0) {
                        let name = u["name"].as_str().filter(|n| !n.is_empty()).or(u["id"].as_str()).unwrap_or_default();
                        let version = u["version"].as_str().unwrap_or_default();
                        let why = k["name"].as_str().filter(|n| !n.is_empty()).or(k["kind"].as_str()).unwrap_or("still in use");
                        self.refused.push(shown(&format!("{name} {version}: {why}"), LONGEST_NOTE));
                    }
                }
                self.said = if removed_count > 0 {
                    format!(
                        "Removed {} unused {}, reclaimed {}.",
                        removed_count,
                        if removed_count == 1 { "version" } else { "versions" },
                        crate::library::files::size_text(reclaimed)
                    )
                } else {
                    "No unused versions were removed.".into()
                };
                self.read(c);
            }
            (Step::Upgrade(key), Ok(r)) => match r["job"].as_u64() {
                Some(job) => c.ask_after(POLL, Any::Plugins(Step::Job(key, job)), "versions.job", json!({"job": job})),
                None => self.finished(&key, &r, c), // the libraries' choice alone: its `items` is a count,
            },
            (Step::Job(key, job), Ok(r)) => {
                if r["state"] == "running" {
                    self.progress = format!("Upgrading {} of {}...", r["checked"].as_u64().unwrap_or(0), r["total"].as_u64().unwrap_or(0));
                    c.ask_after(POLL, Any::Plugins(Step::Job(key, job)), "versions.job", json!({"job": job}));
                } else {
                    self.finished(&key, &r, c);
                }
            }
            (Step::Lookup(key), Ok(r)) => {
                let job = r["job"].as_u64().unwrap_or(0);
                c.ask_after(POLL, Any::Plugins(Step::LookupJob(key, job)), "packages.job", json!({"job": job}));
            }
            (Step::LookupJob(key, job), Ok(r)) => match r["state"].as_str() {
                Some("running") => c.ask_after(POLL, Any::Plugins(Step::LookupJob(key, job)), "packages.job", json!({"job": job})),
                Some("done") => {
                    self.progress.clear();
                    let name = self.groups().iter().find(|g| g.key == key).map_or_else(|| key.id.clone(), |g| g.name.clone());
                    match offered(&r["lookup"]["plugins"][0]) {
                        // Another page or level by now: nothing is asked there.
                        (Some(ctx), line) if self.key() == Some(&key) => {
                            c.notice = Some((format!("Install {name} {}?", key.version), line, vec!["Install".into(), "Cancel".into()]));
                            self.asking = Some(Ask::Install(ctx, name));
                        }
                        (Some(_), _) => {}
                        (None, line) => self.stopped(&line),
                    }
                }
                _ => self.stopped(r["error"].as_str().unwrap_or_default()),
            },
            (_, Err(e)) => self.stopped(&e.message),
        }
    }
}

impl Page for Plugins {
    fn open(&mut self, c: &mut Ctx) {
        // An upgrade under way goes on, and its end is said here.
        if self.progress.is_empty() {
            *self = Plugins { prune: self.prune, ..Default::default() };
        }
        self.read(c);
    }

    fn noun(&self) -> &'static str {
        "Plugins"
    }

    fn rows(&self) -> Vec<SettingData> {
        let busy = !self.progress.is_empty();
        let rows: Vec<SettingData> = match (&self.level, self.group()) {
            (Level::Actions(_), Some(g)) => Plugins::actions(g)
                .into_iter()
                .map(|a| match a {
                    Act::All => choice(format!("Upgrade all ({})", g.own().count()), format!("to {}", g.to)),
                    Act::Pick => choice("Review & pick", ""),
                    Act::Install => choice(format!("Install {}", g.key.version), ""),
                    Act::Library(i) => {
                        let l = &g.libraries[i];
                        switch(format!("Use {} for {}", if l.using.is_empty() { &g.to } else { &l.using }, l.name), !l.using.is_empty())
                    }
                    Act::Update(i) => choice(format!("Update {}", g.libraries[i].name), ""),
                    Act::Prune => switch(format!("Remove {} when nothing uses it", g.key.version), self.prune),
                })
                .collect(),
            (Level::Pick(_, off), Some(g)) => {
                let n = g.own().filter(|s| !off.contains(&s.id)).count();
                let all = choice(format!("Upgrade chosen ({n})"), format!("to {}", g.to));
                std::iter::once(if n == 0 { faint(all) } else { all }).chain(g.own().map(|s| SettingData { value: s.kind.into(), ..switch(s.name.clone(), !off.contains(&s.id)) })).collect()
            }
            _ if self.groups.is_none() && self.error.is_empty() => return vec![SettingData { busy: true, fluid: true, ..row("Reading your sounds…", "") }],
            // A placeholder row, so the list is never empty and the rail past it is still reached (as Installed's is).
            _ if self.groups().is_empty() && self.unused.is_empty() => return vec![faint(row(if self.error.is_empty() { "Every sound has its plugin" } else { "Not read" }, ""))],
            _ => {
                let mut rows: Vec<SettingData> = self.groups().iter().map(|g| choice(format!("{} {}", g.name, g.key.version), g.value())).collect();
                if !self.unused.is_empty() {
                    let reclaim = crate::library::files::size_text(self.unused_bytes());
                    rows.push(choice(format!("Clean up unused versions (reclaim {reclaim})"), format!("{}", self.unused.len())));
                }
                rows
            }
        };
        if busy { rows.into_iter().map(faint).collect() } else { rows }
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![head("Compatibility & upgrades")];
        if !self.error.is_empty() {
            lines.extend(failed(&format!("Your sounds could not be read: {}", self.error)));
        }
        if !self.progress.is_empty() {
            lines.extend(said(&self.progress));
        }
        if !self.said.is_empty() {
            lines.extend(said(&self.said));
        }
        if !self.refused.is_empty() {
            lines.push(head("Not done"));
            lines.extend(self.refused.iter().flat_map(|r| failed(r)));
        }
        let under = match self.level {
            Level::Versions => at.and_then(|a| self.groups().get(a)),
            _ => self.group(),
        };
        if let Some(g) = under {
            lines.push(head(&format!("{} {}", g.name, g.key.version)));
            lines.extend(said(&g.state()));
            if !g.to.is_empty() {
                lines.push(head(&format!("Version {}", g.to)));
                lines.extend(said(&g.note()));
            }
            let own = g.own().count();
            lines.push(head("Used by"));
            if own > 0 {
                lines.extend(said(&format!("{} of your own", plural(own))));
            }
            for l in &g.libraries {
                lines.extend(said(&format!("{}: {}, read-only", l.name, plural(l.items as usize))));
            }
            if g.libraries.is_empty() && own < g.sounds.len() {
                lines.extend(said(&format!("{} in folders of their own, read-only: copy them to upgrade them", plural(g.sounds.len() - own))));
            }
        } else if self.level == Level::Versions && self.groups.is_some() && !self.unused.is_empty() && at == Some(self.groups().len()) {
            lines.push(head("Unused plugin versions"));
            for u in &self.unused {
                let label = if u.name.is_empty() { &u.id } else { &u.name };
                lines.extend(said(&format!("{} {} ({})", label, u.version, crate::library::files::size_text(u.bytes))));
            }
        } else if self.groups.is_some() && self.groups().is_empty() {
            lines.extend(said("The plugin version each of your sounds was saved with is installed, and none has a newer one that opens it."));
        }
        if !self.unreadable.is_empty() {
            lines.push(head("Could not be read"));
            lines.extend(self.unreadable.iter().flat_map(|n| said(n)));
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        if !self.progress.is_empty() {
            return;
        }
        let Some(g) = self.group().cloned() else {
            if self.groups.is_some() && !self.unused.is_empty() && at == self.groups().len() {
                self.cleanup_unused(c);
                return;
            }
            if let Some(key) = self.groups().get(at).map(|g| g.key.clone()) {
                self.level = Level::Actions(key);
                self.said.clear();
                self.refused.clear();
                c.level = Some(Some(0));
            }
            return;
        };
        if let Level::Pick(_, off) = &mut self.level {
            let sounds: Vec<&Sound> = g.own().collect();
            match at.checked_sub(1).and_then(|i| sounds.get(i)) {
                Some(s) => {
                    if !off.remove(&s.id) {
                        off.insert(s.id.clone());
                    }
                }
                None => {
                    let ids: Vec<&str> = sounds.iter().filter(|s| !off.contains(&s.id)).map(|s| s.id.as_str()).collect();
                    if !ids.is_empty() {
                        self.ask(format!("Upgrade {} to {}?", plural(ids.len()), g.to), json!({"scope": "selected", "items": ids}), c);
                    }
                }
            }
            return;
        }
        match Plugins::actions(&g).get(at) {
            Some(Act::All) => self.ask(format!("Upgrade {} to {}?", plural(g.own().count()), g.to), json!({"scope": "all-user"}), c),
            Some(Act::Pick) => {
                self.level = Level::Pick(g.key.clone(), BTreeSet::new());
                c.level = Some(Some(0));
            }
            Some(Act::Install) => {
                self.said.clear();
                self.refused.clear();
                self.progress = format!("Looking for {} {}...", g.name, g.key.version);
                let wanted = json!({"plugins": [{"format": g.key.format, "id": g.key.id, "version": g.key.version}], "refresh": true});
                c.ask(Any::Plugins(Step::Lookup(g.key)), "packages.lookup", wanted);
            }
            Some(Act::Library(i)) => {
                let l = &g.libraries[*i];
                if l.using.is_empty() {
                    self.ask(format!("Use {} for {}?", g.to, l.name), json!({"libraries": [l.id]}), c);
                } else {
                    let back = json!({"format": g.key.format, "pluginId": g.key.id, "fromVersion": g.key.version, "toVersion": l.using, "revertLibraries": [l.id]});
                    self.start(g.key.clone(), back, c);
                }
            }
            Some(Act::Update(_)) => c.go = Some(Go::Manager(crate::library::UPDATES)),
            Some(Act::Prune) => self.prune = !self.prune,
            None => {}
        }
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        match (self.asking.take(), choice) {
            (Some(Ask::Upgrade(key, params)), Some(0)) => self.start(key, params, c),
            (Some(Ask::Install(ctx, name)), Some(0)) => c.go = Some(Go::Install(Box::new(ctx), name)),
            _ => {}
        }
    }

    fn back(&mut self, c: &mut Ctx) -> bool {
        let (to, at) = match &self.level {
            Level::Versions => return false,
            Level::Actions(k) => (Level::Versions, self.groups().iter().position(|g| g.key == *k)),
            Level::Pick(k, _) => (Level::Actions(k.clone()), Some(1)),
        };
        self.level = to;
        c.level = Some(at);
        true
    }

    fn path(&self) -> Vec<String> {
        let Some(g) = self.group() else { return vec![] };
        let mut path = vec![format!("{} {}", g.name, g.key.version)];
        if matches!(self.level, Level::Pick(..)) {
            path.push("Review & pick".into());
        }
        path
    }

    fn message(&self) -> String {
        if self.progress.is_empty() { self.said.clone() } else { self.progress.clone() }
    }
}

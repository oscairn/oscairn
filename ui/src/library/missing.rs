// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finding the open Performance's missing plugins (RFC 0031, step 12; ui/LIBRARY-APP.md D15), opened from the Parts list:
//! `packages.lookup` says which package of the repositories this device uses brings each, those are ticked to install and
//! the others say why they are not offered. Nothing is read from the network until "Look again", nothing is installed
//! until "Install", and "Not now" goes back having done neither.

use super::catalog_flow::{Ctx, Req};
use super::*;
use crate::apps::prompt::shown;
use std::collections::VecDeque;

/// JSON-RPC's "Method not found": an engine without packages.lookup.
const UNKNOWN_METHOD: i64 = -32601;
/// Text of a package or a plugin as a line shows it, at most this long.
const LONGEST: usize = 160;

/// A failure's reason (session.status) that says the plugin is not on this device, not that it stopped or refused its state.
pub fn absent(reason: &str) -> bool {
    reason.contains(" is not here (")
}

/// A missing plugin and what the lookup says of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    id: String,
    version: String,
    /// The Performance's name for it, else its ID.
    name: String,
    status: String,
    reason: String,
    detail: String,
    /// Its publisher's reason not to use this version, or empty.
    yanked: String,
    publisher: String,
    repository: String,
    size: u64,
    /// Another build than the Performance's may come: only its publisher is known to be the same.
    any_build: bool,
    /// The install that brings it, where one is offered.
    offer: Option<Ctx>,
    ticked: bool,
}

impl Plugin {
    fn from_json(v: &Value, names: &[(String, String)]) -> Plugin {
        let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let (id, version, sha256) = (text(v, "id"), text(v, "version"), text(v, "sha256"));
        let c = &v["candidates"][0];
        let digest = c["checked"] != "publisher";
        let locked = if digest { json!([{"format": v["format"], "id": id, "version": version, "sha256": sha256}]) } else { Value::Null };
        let offer = (v["status"] == "available" && c.is_object()).then(|| Ctx {
            source: text(c, "repository"),
            id: text(c, "package"),
            version: text(c, "version"),
            publisher: text(c, "publisher"),
            publisher_key: text(c, "publisherKey"),
            replace: false,
            accept: false,
            locked,
            grant: Value::Null,
            optional: None,
        });
        let yanked = text(c, "yanked");
        let stands = format!("{id} {version} is not here (");
        Plugin {
            name: names.iter().find(|n| n.1.starts_with(&stands)).map(|n| shown(&n.0, LONGEST)).filter(|n| !n.is_empty()).unwrap_or_else(|| shown(&id, LONGEST)),
            status: text(v, "status"),
            reason: text(v, "reason"),
            detail: shown(&text(v, "detail"), LONGEST),
            publisher: shown(&text(c, "publisher"), LONGEST),
            repository: shown(&text(c, "repositoryName"), LONGEST),
            size: c["size"].as_u64().unwrap_or(0),
            any_build: !digest && !sha256.is_empty(),
            ticked: offer.is_some() && yanked.is_empty(),
            yanked: shown(&yanked, LONGEST),
            version: shown(&version, LONGEST),
            id,
            offer,
        }
    }

    /// What its row's value says.
    fn short(&self) -> &'static str {
        match (self.status.as_str(), self.reason.as_str()) {
            ("installed", _) => "Installed",
            ("available", _) if !self.yanked.is_empty() => "Not recommended",
            ("available", _) => "Available",
            ("newer", _) => "Only a newer version",
            ("unavailable", "platform") => "Not for this device",
            ("unavailable", "system") => "Needs an update",
            ("unavailable", "withdrawn") => "Withdrawn",
            ("unavailable", _) => "Another publisher's",
            ("notRead", _) => "Not found yet",
            _ => "Not found",
        }
    }

    fn line(&self) -> String {
        let (v, d) = (&self.version, &self.detail);
        match (self.status.as_str(), self.reason.as_str()) {
            ("installed", _) => format!("{v} is installed. Reload the Performance to play it."),
            ("available", _) => {
                let by = if self.publisher.is_empty() { String::new() } else { format!(", by {}", self.publisher) };
                let size = if self.size > 0 { format!(", {}", super::files::size_text(self.size)) } else { String::new() };
                let mut line = format!("{v} is in {}{by}{size}.", self.repository);
                if !self.yanked.is_empty() {
                    line += &format!(" Its publisher marked it as not recommended: \"{}\".", self.yanked);
                }
                if self.any_build {
                    line += " It may not be the build the Performance was saved with, and may sound different.";
                }
                line
            }
            ("newer", _) => format!("Version {d} is published, but it doesn't say it can open sounds saved with {v}."),
            ("unavailable", "platform") => format!("{v} is published, but not for this device."),
            ("unavailable", "system") => format!("{v} needs a system update: Oscairn {d} or later."),
            ("unavailable", "withdrawn") => format!("{v} was withdrawn: \"{d}\"."),
            ("unavailable", _) => format!("{v} is in {d}, but nothing shows it is from the publisher or the build this was saved with, so it isn't offered."),
            ("notRead", _) => format!("{v} isn't in what this device has read. Look again reads your repositories."),
            _ => format!("{v} isn't in any repository you use."),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Choice {
    Looking,
    Plugin(usize),
    Install,
    Reload,
    Look,
    NotNow,
}

/// One plugin of a `packages.lookup` answer: the install that brings it, if one is offered, and what is said of it.
pub fn offered(v: &Value) -> (Option<Ctx>, String) {
    let p = Plugin::from_json(v, &[]);
    let line = p.line();
    (p.offer, line)
}

/// The page: what was found, and what it is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Missing {
    /// The Performance's failures: each instrument's name and its reason, which starts with the plugin's ID and version.
    names: Vec<(String, String)>,
    /// None until the first lookup has answered.
    plugins: Option<Vec<Plugin>>,
    /// What each repository not looked in, or not read again, has to say.
    repositories: Vec<String>,
    none_on: bool,
    error: String,
    /// The lookup out, by number: an answer to an older one is let go.
    looking: Option<u64>,
    installing: bool,
    queue: VecDeque<Ctx>,
}

impl Missing {
    fn plugins(&self) -> &[Plugin] {
        self.plugins.as_deref().unwrap_or_default()
    }

    fn choices(&self) -> Vec<Choice> {
        let mut rows: Vec<Choice> = (0..self.plugins().len()).map(Choice::Plugin).collect();
        if self.plugins.is_none() && self.looking.is_some() {
            rows.push(Choice::Looking);
        } else {
            if self.plugins().iter().any(|p| p.offer.is_some()) {
                rows.push(Choice::Install);
            }
            if self.plugins().iter().any(|p| p.status == "installed") {
                rows.push(Choice::Reload);
            }
            rows.push(Choice::Look);
        }
        rows.push(Choice::NotNow);
        rows
    }

    pub fn rows(&self) -> Vec<SettingData> {
        let row = |label: &str| SettingData { label: label.into(), kind: 2, ..Default::default() };
        self.choices()
            .into_iter()
            .map(|c| match c {
                Choice::Looking => SettingData { busy: true, fluid: true, ..row("Looking for them…") },
                Choice::Plugin(i) => {
                    let p = &self.plugins()[i];
                    let offered = p.offer.is_some();
                    SettingData { value: p.short().into(), kind: if offered { 1 } else { 2 }, on: p.ticked, switch: offered, ..row(&p.name) }
                }
                Choice::Install => row("Install"),
                Choice::Reload => row("Reload the Performance"),
                Choice::Look => row("Look again"),
                Choice::NotNow => row("Not now"),
            })
            .collect()
    }

    pub fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let text = |t: &str| wrap(t, INFO_WIDTH).into_iter().map(|t| InfoLine { text: t.into(), ..Default::default() }).collect::<Vec<_>>();
        let mut lines = vec![head("Missing plugins")];
        if !self.error.is_empty() {
            lines.extend(text(&self.error));
        } else if self.none_on {
            lines.extend(text("No repository is on. Settings lists them."));
        } else if self.plugins.as_ref().is_some_and(Vec::is_empty) {
            lines.extend(text("Every plugin of this Performance is here."));
        } else {
            lines.extend(text("The Performance keeps their places and their sounds until they are here."));
        }
        for p in self.plugins() {
            lines.push(head(&p.name));
            lines.extend(text(&p.line()));
        }
        lines.extend(self.repositories.iter().flat_map(|r| text(r)));
        lines
    }

    /// The installs that bring what is ticked: a package that brings several once, held to every build it must be.
    fn installs(&self) -> Vec<Ctx> {
        let mut out: Vec<Ctx> = Vec::new();
        for ctx in self.plugins().iter().filter(|p| p.ticked).filter_map(|p| p.offer.as_ref()) {
            match out.iter_mut().find(|o| o.source == ctx.source && o.id == ctx.id && o.version == ctx.version) {
                Some(same) => {
                    let both: Vec<Value> = [&same.locked, &ctx.locked].into_iter().filter_map(Value::as_array).flatten().cloned().collect();
                    same.locked = if both.is_empty() { Value::Null } else { json!(both) };
                }
                None => out.push(ctx.clone()),
            }
        }
        out
    }
}

impl Screen {
    /// Opened by the Parts list for the open Performance's `failures` (name and reason); closed, it goes back there.
    pub fn missing_for(&mut self, names: Vec<(String, String)>) {
        self.enter(Mode::Missing(Box::new(Missing { names, ..Default::default() })));
        self.asker = true;
        self.lookup(false);
        self.show();
    }

    fn missing_mut(&mut self) -> Option<&mut Missing> {
        match &mut self.mode {
            Mode::Missing(m) => Some(m),
            _ => None,
        }
    }

    fn lookup(&mut self, refresh: bool) {
        self.lookups += 1;
        let n = self.lookups;
        let Some(m) = self.missing_mut() else { return };
        m.looking = Some(n);
        m.error.clear();
        self.push(Request::Pkg(Req::Lookup(n)), "packages.lookup", if refresh { json!({"refresh": true}) } else { json!({}) });
    }

    /// The job of a lookup, or why there is none.
    pub(super) fn lookup_job(&mut self, n: u64, result: Result<Value, Error>) {
        match result {
            Ok(r) => self.lookup_ask(n, r["job"].as_u64().unwrap_or(0)),
            Err(e) if e.code == UNKNOWN_METHOD => self.lookup_failed(n, "This engine can't look for missing plugins yet.".into()),
            Err(e) => self.lookup_failed(n, e.message),
        }
    }

    fn lookup_ask(&mut self, n: u64, job: u64) {
        self.push_after(Duration::from_millis(100), Request::Pkg(Req::LookupPoll(n, job)), "packages.job", json!({"job": job}));
    }

    fn lookup_failed(&mut self, n: u64, why: String) {
        if let Some(m) = self.missing_mut().filter(|m| m.looking == Some(n)) {
            m.looking = None;
            m.error = shown(&why, LONGEST);
            self.say("");
            self.b.reset_cursor();
        }
    }

    pub(super) fn lookup_poll(&mut self, n: u64, job: u64, result: Result<Value, Error>) {
        let state = match result {
            Ok(r) => r,
            Err(e) => return self.lookup_failed(n, e.message),
        };
        let Some(m) = self.missing_mut().filter(|m| m.looking == Some(n)) else { return };
        match state["state"].as_str() {
            Some("running") => return self.lookup_ask(n, job),
            Some("done") => {}
            _ => return self.lookup_failed(n, state["error"].as_str().unwrap_or_default().into()),
        }
        let found: Vec<Plugin> = state["lookup"]["plugins"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let mut p = Plugin::from_json(p, &m.names);
                // What the person ticked or not stays so.
                if let Some(was) = m.plugins().iter().find(|w| w.id == p.id && w.version == p.version && w.offer == p.offer) {
                    p.ticked = was.ticked;
                }
                p
            })
            .collect();
        let repositories = state["lookup"]["repositories"].as_array().cloned().unwrap_or_default();
        m.none_on = repositories.is_empty();
        m.repositories = repositories
            .iter()
            .filter_map(|r| {
                let (name, error) = (shown(r["name"].as_str().unwrap_or_default(), LONGEST), shown(r["error"].as_str().unwrap_or_default(), LONGEST));
                match (error.is_empty(), r["read"] == true) {
                    (false, _) => Some(format!("{name} could not be read: {error}")),
                    (true, false) => Some(format!("{name} hasn't been read on this device yet.")),
                    (true, true) => None,
                }
            })
            .collect();
        let same = m.plugins.as_ref().map(Vec::len) == Some(found.len());
        m.plugins = Some(found);
        m.looking = None;
        if !same {
            self.b.reset_cursor();
        }
        if self.message == LOOKING {
            self.say("");
        }
    }

    pub(super) fn missing_press(&mut self, at: usize) -> Outcome {
        let Some(m) = self.missing_mut() else { return Outcome::Stay };
        let Some(choice) = m.choices().get(at).copied() else { return Outcome::Stay };
        let busy = m.installing || m.looking.is_some();
        match choice {
            Choice::NotNow => self.leave(),
            Choice::Plugin(i) => {
                if let Some(p) = m.plugins.as_mut().and_then(|l| l.get_mut(i)) {
                    p.ticked = p.offer.is_some() && !p.ticked;
                    let line = p.line();
                    self.say(line);
                }
            }
            _ if busy => {}
            Choice::Looking => {}
            Choice::Look => {
                self.say(LOOKING);
                self.lookup(true);
            }
            Choice::Reload => return Outcome::Reload,
            Choice::Install => {
                let list = m.installs();
                if list.is_empty() {
                    self.say("Choose at least one plugin.");
                    return Outcome::Stay;
                }
                let warned: Vec<String> = m.plugins().iter().filter(|p| p.ticked && !p.yanked.is_empty()).map(|p| format!("{} {}: \"{}\"", p.name, p.version, p.yanked)).collect();
                if warned.is_empty() {
                    self.missing_install();
                } else {
                    self.notice = Some(("Not recommended".into(), format!("The publisher marked this as not recommended.\n{}", warned.join("\n")), vec!["Install anyway".into(), "Cancel".into()]));
                    self.notice_for = Some(NoticeFor::Yanked);
                }
            }
        }
        Outcome::Stay
    }

    /// The ticked ones installed one after another, each as the Catalog installs a package, its questions included.
    pub(super) fn missing_install(&mut self) {
        let Some(m) = self.missing_mut() else { return };
        m.queue = m.installs().into();
        m.installing = true;
        self.missing_next(true);
    }

    /// An install ended: the next, or, at the last one or one that was refused or declined, what is missing looked up again.
    pub(super) fn missing_next(&mut self, installed: bool) {
        let Some(m) = self.missing_mut().filter(|m| m.installing) else { return };
        match m.queue.pop_front().filter(|_| installed) {
            Some(ctx) => self.install_package(ctx),
            None => {
                m.queue.clear();
                m.installing = false;
                self.lookup(false);
            }
        }
    }
}

const LOOKING: &str = "Reading your repositories...";

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Installing an archive (ui/LIBRARY-APP.md D2; LibraryPane.cpp `install`, `InstallChoices`, `describeSigner`): its contents
//! are read (`library.contents`), then what it holds is asked about: who signed it, how it goes in (into the user's
//! own Sounds and Performances to edit, or as a locked library), which items, the plugin builds it adds with who
//! signed each, its license and where its source is, and a warning for builds from an unknown source or a revoked
//! key (RFC 0006). Install (or "Install anyway" where unknown code would be accepted) sends `library.install`.
//! The choices are a modal over the Library (#990, install.slint `PreinstallModal`): where it goes is a toggle above the
//! list, the packages it needs are listed with whether they are here, and Cancel and Install stay at its foot.

use super::*;
use crate::apps::prompt::clean;
use crate::nav::Action;

/// Who signed a build, or the archive (`library.contents`' `signer` and each `code` entry).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signer {
    pub kind: String,
    pub name: String,
    pub version: String,
    pub platform: String,
    /// `trusted`, `unknown`, `revoked` or `unsigned`.
    pub status: String,
    pub key: String,
    pub key_name: String,
    pub public_key: String,
}

impl Signer {
    pub fn from_json(v: &Value) -> Signer {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Signer { kind: text("kind"), name: text("name"), version: text("version"), platform: text("platform"), status: text("status"), key: text("key"), key_name: text("keyName"), public_key: text("publicKey") }
    }
}

/// A key's ID as people read it (RFC 0006's fingerprint, SigningKeys.h `fingerprint`): its digits in groups of four.
pub fn fingerprint(id: &str) -> String {
    id.chars().collect::<Vec<_>>().chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
}

/// Who signed an archive (LibraryPane.cpp `describeSigner`).
pub fn describe_signer(s: &Signer) -> String {
    let key_name = clean(&s.key_name);
    let who = if key_name.is_empty() { format!("key {}", fingerprint(&s.key)) } else { format!("{key_name} ({})", fingerprint(&s.key)) };
    match s.status.as_str() {
        "trusted" => format!("Signed by {who}, a key you trust"),
        "unknown" => format!("Signed by {who}, not a key you trust"),
        "revoked" => format!("Signed by {who}, which is revoked"),
        _ => "Not signed".into(),
    }
}

/// One item an archive holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub ticked: bool,
    /// An item in an optional part: the part's ID, else empty.
    pub part: String,
}

/// What a row of the choices is, by its place in its list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Own,
    Locked,
    Part(usize),
    Everything,
    Program(usize),
    Item(usize),
    ExactVersions,
    Install,
    Cancel,
}

/// What a touch on the modal reached (install.slint `PreinstallState`'s callbacks).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tap {
    /// The destination toggle: the user's own (true) or locked.
    Own(bool),
    /// Row `k` of the list.
    Row(usize),
    Cancel,
    Install,
}

/// Soft relation to the plugin package a model package belongs to (`library.contents`' `modelsFor`, RFC 0052).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelsFor {
    pub id: String,
    pub version: String,
    pub installed: bool,
    pub warning: String,
    pub repository: String,
    pub repository_name: String,
}

impl ModelsFor {
    pub fn from_json(v: &Value) -> Option<ModelsFor> {
        let obj = v.as_object()?;
        let text = |k: &str| obj.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        Some(ModelsFor {
            id: text("id"),
            version: text("version"),
            installed: obj.get("installed").and_then(|x| x.as_bool()).unwrap_or(false),
            warning: text("warning"),
            repository: text("repository"),
            repository_name: text("repositoryName"),
        })
    }
}

/// A package the archive needs or brings (#990): `included` (a part it holds), `installed`, `download` or `missing`.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub name: String,
    pub detail: String,
    pub state: String,
}

impl Need {
    /// The words of its pill.
    pub fn badge(&self) -> &'static str {
        match self.state.as_str() {
            "included" => "Included",
            "installed" => "Installed",
            "download" => "Will download",
            _ => "Not available",
        }
    }
}

/// The most packages pinned under the list (#990).
pub const PINNED: usize = 3;

/// The plugins named in each warning kept in view above the list; the details name every one.
const WARNED: usize = 2;

/// The destination toggle's words (#990).
pub const OWN: &str = "Import to My Library (editable)";
pub const LOCKED: &str = "Install as Locked Pack";

impl Held {
    /// An optional part (RFC 0050): its item count and size for its kind, on until the user says otherwise.
    pub fn part(q: &Value) -> Held {
        let items = q["items"].as_u64().unwrap_or_default();
        let size = super::files::size_text(q["installed"].as_u64().unwrap_or_default());
        let what = format!("{items} {}, {size}", if items == 1 { "item" } else { "items" });
        Held { kind: what, id: q["id"].as_str().unwrap_or_default().into(), name: q["name"].as_str().unwrap_or_default().into(), ticked: true, part: String::new() }
    }
}

/// An archive's contents and the choices made so far.
#[derive(Clone, Debug, PartialEq)]
pub struct Install {
    pub file: std::path::PathBuf,
    pub name: String,
    pub kind: String,
    pub items: Vec<Held>,
    /// A package with parts (RFC 0050): its optional parts the archive holds, each a checkbox, on by default.
    pub parts: Vec<Held>,
    /// The plugins and apps that can be chosen beside the items (RFC 0006); None where the engine does not offer it.
    pub programs: Option<Vec<Held>>,
    pub code: Vec<Signer>,
    pub signer: Signer,
    pub license: String,
    pub source: Option<(String, String)>,
    /// RFC 0052: soft relation to the plugin package when this archive is a model package.
    pub models_for: Option<ModelsFor>,
    /// Into the user's own Sounds and Performances (else a locked library).
    pub own: bool,
    /// Installing says yes to code from an unknown source.
    pub asks: bool,
    /// Install the archive's exact plugin/dependency versions instead of reusing newer compatible ones (#1037).
    pub exact_versions: bool,
    /// The packages it brings and needs (#990).
    pub needs: Vec<Need>,
    /// The choice under the dial's cursor, by its place in `choices`.
    pub focus: usize,
    /// The modal's body's first row in view.
    pub first: usize,
    /// Why Install did nothing ("Choose at least one item."), said at its foot.
    pub message: String,
}

impl Install {
    pub fn from_json(file: std::path::PathBuf, v: &Value) -> Install {
        let kind = v["kind"].as_str().unwrap_or_default().to_string();
        let code: Vec<Signer> = v["code"].as_array().into_iter().flatten().map(Signer::from_json).collect();
        let asks = code.iter().any(|c| c.status != "trusted" && c.status != "revoked");
        let mut items: Vec<Held> = v["items"].as_array().into_iter().flatten().map(|i| Held { kind: i["kind"].as_str().unwrap_or_default().into(), id: i["id"].as_str().unwrap_or_default().into(), name: i["name"].as_str().unwrap_or_default().into(), ticked: true, part: i["part"].as_str().unwrap_or_default().into() }).collect();
        // Under a heading for each kind there is: Performances, then Sounds, then the rest (the types in their order).
        let rank = |k: &str| match k {
            "performance" => 0,
            "sound" => 1,
            "setlist" => 2,
            _ => 3,
        };
        items.sort_by_key(|i| rank(&i.kind));
        let parts = v["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| q["role"] == "optional" && q["here"] != false)
            .map(Held::part)
            .collect();
        let programs = v["programs"].as_array().map(|l| {
            let text = |x: &Value, k: &str| x[k].as_str().unwrap_or_default().to_string();
            l.iter().map(|x| Held { kind: if x["kind"] == "app" { "App" } else { "Plugin" }.into(), id: text(x, "id"), name: text(x, "name"), ticked: true, part: String::new() }).collect()
        });
        let text = |x: &Value, k: &str| clean(x[k].as_str().unwrap_or_default());
        // What it holds beside its items (a plugin build, an asset library, an app), then the packages it names.
        let mut needs: Vec<Need> = v["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|q| q["role"] == "required" && q["here"] != false && matches!(q["kind"].as_str(), Some("build" | "assets" | "app")))
            .map(|q| {
                let what = match q["kind"].as_str() {
                    Some("build") => "Plugin builds",
                    Some("assets") => "Samples",
                    _ => "App",
                };
                let name = text(q, "name");
                Need { name: if name.is_empty() { what.to_string() } else { name }, detail: text(q, "version"), state: "included".into() }
            })
            .collect();
        needs.extend(v["needs"].as_array().into_iter().flatten().map(|n| Need { name: text(n, "id"), detail: text(n, "version"), state: text(n, "state") }));
        let mut install = Install {
            file,
            programs,
            name: v["name"].as_str().unwrap_or_default().into(),
            own: kind != "library" && kind != "package",
            kind,
            items,
            parts,
            code,
            signer: Signer::from_json(&v["signer"]),
            license: v["license"].as_str().unwrap_or_default().into(),
            source: v["source"].as_object().map(|s| (s.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_string(), s.get("revision").and_then(|v| v.as_str()).unwrap_or_default().to_string())),
            models_for: ModelsFor::from_json(&v["modelsFor"]),
            asks,
            exact_versions: false,
            needs,
            focus: 0,
            first: 0,
            message: String::new(),
        };
        // The cursor starts on Install, or on Cancel where Install says yes to unknown code.
        install.focus = install.choices().len() - if asks { 2 } else { 1 };
        install
    }

    /// A plugin or asset package holds no items, so offers no choice of how: its builds go into the store either way.
    /// So does a package with parts (RFC 0050) that has no library part.
    pub fn package(&self) -> bool {
        self.kind == "plugin" || self.kind == "asset" || (self.kind == "package" && self.items.is_empty())
    }

    fn programs(&self) -> &[Held] {
        self.programs.as_deref().unwrap_or_default()
    }

    fn everything(&self) -> bool {
        self.items.iter().chain(self.programs()).chain(&self.parts).all(|x| x.ticked)
    }

    /// The dial's stops in their order: how it goes in (the toggle), the rows, then Cancel and Install at the foot.
    pub fn choices(&self) -> Vec<Choice> {
        let mut rows = if self.package() { vec![] } else { vec![Choice::Own, Choice::Locked] };
        rows.extend(self.content());
        rows.extend([Choice::Cancel, Choice::Install]);
        rows
    }

    /// Whether the archive carries or depends on versioned plugins/packages, so the "Install exact versions" toggle applies (#1037).
    pub fn has_versions(&self) -> bool {
        !self.needs.is_empty() || !self.code.is_empty() || self.programs.as_ref().is_some_and(|p| !p.is_empty())
    }

    /// The list's rows: the optional parts, everything or not, the plugins and apps, the items, and exact-versions toggle.
    pub fn content(&self) -> Vec<Choice> {
        let mut rows: Vec<Choice> = (0..self.parts.len()).map(Choice::Part).collect();
        if self.programs.is_some() {
            rows.push(Choice::Everything);
        }
        rows.extend((0..self.programs().len()).map(Choice::Program));
        rows.extend((0..self.items.len()).map(Choice::Item));
        if self.has_versions() {
            rows.push(Choice::ExactVersions);
        }
        rows
    }

    /// The choice under the cursor.
    pub fn focused(&self) -> Option<Choice> {
        self.choices().get(self.focus).copied()
    }

    /// The Install button's words.
    pub fn install_label(&self) -> &'static str {
        if self.asks {
            "Install anyway"
        } else {
            "Install"
        }
    }

    /// The line under the toggle: what the chosen destination does.
    pub fn helper(&self) -> &'static str {
        if self.own {
            "Copies its Performances and Sounds into your own, to edit, rename and tag freely."
        } else {
            "Installs it as a library of its own, locked: Save does not change it, and it is removed whole."
        }
    }

    /// "Contents: 2 Performances · 1 Sound".
    pub fn contents_head(&self) -> String {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for i in &self.items {
            match counts.iter_mut().find(|(k, _)| *k == i.kind) {
                Some((_, n)) => *n += 1,
                None => counts.push((i.kind.clone(), 1)),
            }
        }
        let said: Vec<String> = counts
            .iter()
            .map(|(k, n)| {
                let name = super::item::Kind::from_key(k).map_or_else(|| clean(k), |k| if *n == 1 { k.singular() } else { k.plural() }.to_string());
                format!("{n} {name}")
            })
            .collect();
        if said.is_empty() {
            "Contents".into()
        } else {
            format!("Contents: {}", said.join(" · "))
        }
    }

    /// The packages pinned under the list: the most pressing first (missing, to download, installed, included), at most
    /// `PINNED`; past that, the details list all of them.
    pub fn needs_shown(&self) -> Vec<&Need> {
        let rank = |n: &Need| ["missing", "download", "installed", "included"].iter().position(|s| *s == n.state).unwrap_or(0);
        let mut shown: Vec<&Need> = self.needs.iter().collect();
        shown.sort_by_key(|n| rank(n));
        shown.truncate(PINNED);
        shown
    }

    /// The line at the foot: why Install did nothing, else what installing fetches first or cannot find.
    pub fn note(&self) -> (String, bool) {
        if !self.message.is_empty() {
            return (self.message.clone(), true);
        }
        let count = |state: &str| self.needs.iter().filter(|n| n.state == state).count();
        let packages = |n: usize| if n == 1 { "1 package it needs is".to_string() } else { format!("{n} packages it needs are") };
        match (count("download"), count("missing")) {
            (0, 0) => (String::new(), false),
            (d, 0) => (format!("{} downloaded first.", packages(d)), false),
            (_, m) => (format!("{} not here, and no repository is on to download them from.", packages(m)), true),
        }
    }

    /// The dial, the knobs and the keys over the modal: a move walks the stops (left and right within the toggle or the
    /// foot, up and down past them), Home and End go to the first and last, a page goes a view of rows, the right knob
    /// scrolls the body, a press presses the stop and Back cancels. What was pressed, for the caller.
    pub fn act(&mut self, action: Action, per_view: usize, most_first: usize) -> Option<Choice> {
        let stops = self.choices();
        let last = stops.len() as i64 - 1;
        let pair = |at: i64| match stops.get(at as usize) {
            Some(Choice::Own | Choice::Locked) => 1,
            Some(Choice::Cancel | Choice::Install) => 2,
            _ => 0,
        };
        let at = self.focus as i64;
        let to = match action {
            Action::Confirm(_) => return self.press(self.focus),
            Action::Cancel(_) => return Some(Choice::Cancel),
            Action::Reset => return None,
            Action::Move { pane: Some(1), by } => {
                self.first = (self.first as i64 + i64::from(by)).clamp(0, most_first as i64) as usize;
                return None;
            }
            Action::Move { by, .. } => at + i64::from(by),
            Action::Arrow { dx, .. } if dx != 0 => {
                let to = at + i64::from(dx.signum());
                if pair(at) != 0 && pair(to) == pair(at) {
                    to
                } else {
                    at
                }
            }
            Action::Arrow { dy, .. } if dy != 0 => {
                let mut to = at + i64::from(dy.signum());
                while pair(to) != 0 && pair(to) == pair(at) {
                    to += i64::from(dy.signum());
                }
                // Up into the toggle lands on the destination chosen.
                if pair(to) == 1 {
                    to = if self.own { 0 } else { 1 };
                }
                to
            }
            Action::Arrow { .. } => at,
            Action::Page(by) => at + i64::from(by) * per_view.max(1) as i64,
            Action::End(by) => {
                if by < 0 {
                    0
                } else {
                    last
                }
            }
        };
        self.focus = to.clamp(0, last) as usize;
        let content = self.content();
        let row = stops.get(self.focus).and_then(|c| content.iter().position(|x| x == c));
        if let Some(k) = row {
            if k < self.first {
                self.first = k;
            } else if k >= self.first + per_view.max(1) {
                self.first = k + 1 - per_view.max(1);
            }
        } else if pair(self.focus as i64) == 2 && pair(at) != 2 {
            // Onto the foot: the body shows its end, the packages it needs and the license.
            self.first = most_first;
        } else if pair(self.focus as i64) == 1 {
            self.first = 0;
        }
        None
    }

    pub fn rows(&self) -> Vec<SettingData> {
        let radio = |label: &str, on: bool| SettingData { label: label.into(), value: if on { "Chosen" } else { "" }.into(), kind: 1, on, ..Default::default() };
        let tick = |name: &str, what: &str, on: bool| {
            let name = clean(name);
            SettingData { label: if name.is_empty() { "Untitled".into() } else { name.into() }, value: what.into(), kind: 1, on, switch: true, ..Default::default() }
        };
        let row = |label: &str| SettingData { label: label.into(), value: String::new().into(), kind: 2, ..Default::default() };
        let focused = self.focused();
        self.content()
            .into_iter()
            .map(|c| (c, match c {
                Choice::Own => radio(OWN, self.own),
                Choice::Locked => radio(LOCKED, !self.own),
                // Its name, then its item count and size (Held.kind).
                Choice::Part(q) => SettingData { label: clean(&self.parts[q].name).into(), ..tick("", &self.parts[q].kind, self.parts[q].ticked) },
                Choice::Everything => tick("Everything", "", self.everything()),
                Choice::Program(p) => tick(&self.programs()[p].name, &self.programs()[p].kind, self.programs()[p].ticked),
                Choice::Item(i) => {
                    let i = &self.items[i];
                    let what = super::item::Kind::from_key(&i.kind).map_or(i.kind.clone(), |k| k.singular().to_string());
                    tick(&i.name, &what, i.ticked)
                }
                Choice::ExactVersions => tick("Install exact versions", if self.exact_versions { "On" } else { "Off" }, self.exact_versions),
                Choice::Install => row(self.install_label()),
                Choice::Cancel => row("Cancel"),
            }))
            .map(|(c, data)| SettingData { cursor: focused == Some(c), ..data })
            .collect()
    }

    /// Stop `at` pressed: a choice is made here, Install and Cancel are the caller's. The cursor goes where it was pressed.
    pub fn press(&mut self, at: usize) -> Option<Choice> {
        let choice = self.choices().get(at).copied()?;
        self.focus = at;
        self.message.clear();
        match choice {
            Choice::Own => self.own = true,
            Choice::Locked => self.own = false,
            Choice::Part(q) => {
                let part = &mut self.parts[q];
                part.ticked = !part.ticked;
                self.items.iter_mut().filter(|i| i.part == part.id).for_each(|i| i.ticked = part.ticked);
            }
            Choice::Everything => {
                let to = !self.everything();
                self.items.iter_mut().chain(self.programs.iter_mut().flatten()).chain(&mut self.parts).for_each(|x| x.ticked = to);
            }
            Choice::Program(p) => {
                if let Some(x) = self.programs.as_mut().and_then(|l| l.get_mut(p)) {
                    x.ticked = !x.ticked;
                }
            }
            Choice::Item(i) => {
                let item = &mut self.items[i];
                item.ticked = !item.ticked;
                // One item of an optional part brings that part, with the others in it left out.
                if let Some(q) = self.parts.iter_mut().find(|q| item.ticked && q.id == item.part) {
                    q.ticked = true;
                }
            }
            Choice::ExactVersions => self.exact_versions = !self.exact_versions,
            Choice::Install | Choice::Cancel => {}
        }
        Some(choice)
    }

    /// The modal's title: "Install Friend Pack".
    pub fn title(&self) -> String {
        let name = clean(&self.name);
        format!("Install {}", if name.is_empty() { "an archive" } else { &name })
    }

    /// Under the title: the file and who signed it.
    pub fn subtitle(&self) -> String {
        let file = self.file.file_name().map_or_else(|| self.file.display().to_string(), |n| n.to_string_lossy().into_owned());
        format!("{}  ·  {}", clean(&file), describe_signer(&self.signer))
    }

    /// What is kept in view above the list: the missing plugin a model package is for, code from an unknown source and
    /// code signed by a revoked key.
    pub fn warnings(&self) -> Vec<InfoLine> {
        let warn = |t: String| InfoLine { text: t.into(), failed: true, ..Default::default() };
        let mut lines = Vec::new();
        if let Some(mf) = self.models_for.as_ref().filter(|m| !m.installed) {
            let text = clean(&mf.warning);
            if !text.is_empty() {
                lines.push(warn(text));
            }
        }
        let mut unknown = Vec::new();
        let mut revoked = Vec::new();
        for c in &self.code {
            let what = format!("{} {} ({})", clean(&c.name), clean(&c.version), clean(&c.platform));
            if c.status == "revoked" {
                revoked.push(what);
            } else if c.status != "trusted" {
                unknown.push(format!("{what}{}", if c.status == "unsigned" { ", unsigned".to_string() } else { format!(", signed by unknown key {}", c.key) }));
            }
        }
        // Each plugin a bullet, the modal wraps them; past two the rest are named in the details, so the foot stays in view.
        let bullets = |list: Vec<String>| {
            let more = list.len().saturating_sub(WARNED);
            list.into_iter().take(WARNED).map(|u| warn(format!("• {u}"))).chain((more > 0).then(|| warn(format!("+{more} more, listed below"))))
        };
        if !unknown.is_empty() {
            lines.push(warn("These plugins run code from an unknown source:".into()));
            lines.extend(bullets(unknown));
        }
        if !revoked.is_empty() {
            lines.push(warn("Signed by a revoked key, so not installed:".into()));
            lines.extend(bullets(revoked));
        }
        lines
    }

    /// The body's end, under the packages: where a model package's plugin is published, how choosing works, the plugins
    /// with who signed each, the license and the source.
    pub fn details(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut lines = Vec::new();
        if let Some(mf) = self.models_for.as_ref().filter(|m| !m.installed) {
            let repo = clean(&mf.repository);
            if !repo.is_empty() {
                lines.extend(wrap(&format!("Plugin package: {} ({repo})", clean(&mf.id)), INFO_WIDTH).into_iter().map(line));
            }
        }
        if self.needs.len() > PINNED {
            lines.push(head("Dependencies"));
            lines.extend(self.needs.iter().map(|n| line(format!("{} {}: {}", n.name, n.detail, n.badge()))));
        }
        if self.programs.is_some() {
            lines.extend(wrap("Untick Everything to choose. What you choose brings what it needs: a setlist its Performances, a Performance or a Sound its plugins and samples.", INFO_WIDTH).into_iter().map(line));
        }
        if !self.code.is_empty() {
            lines.push(head("Plugins"));
            for c in &self.code {
                let s = format!("{} {} ({}): {}{}", clean(&c.name), clean(&c.version), clean(&c.platform), describe_signer(c), if c.status == "revoked" { ", not installed" } else { "" });
                lines.extend(wrap(&s, INFO_WIDTH).into_iter().map(line));
            }
        }
        let license = clean(&self.license);
        if !license.is_empty() || self.source.is_some() {
            lines.push(head("License"));
            if !license.is_empty() {
                lines.extend(wrap(&license, INFO_WIDTH).into_iter().map(line));
            }
            if let Some((url, revision)) = &self.source {
                lines.extend(wrap(&format!("Source: {url} at {revision}"), INFO_WIDTH).into_iter().map(line));
            }
        }
        lines
    }

    /// The request that installs it, or why it does not: at least one item must be ticked.
    pub fn request(&self) -> Result<Value, &'static str> {
        let all = self.items.iter().chain(self.programs()).all(|x| x.ticked);
        let ids = |l: Vec<&Held>| l.into_iter().map(|x| x.id.clone()).collect::<Vec<_>>();
        let ticked = ids(self.items.iter().filter(|i| i.ticked).collect());
        let programs = ids(self.programs().iter().filter(|x| x.ticked).collect());
        if ticked.is_empty() && programs.is_empty() && (!self.package() || self.programs.is_some()) {
            return Err("Choose at least one item.");
        }
        // All of it is an empty list.
        let items = if all { vec![] } else { ticked };
        let mut request = json!({"file": self.file.display().to_string(), "asLibrary": !self.own, "items": items, "acceptUnsignedCode": self.asks});
        if !all && self.programs.is_some() {
            request["programs"] = programs.into();
        }
        if !self.parts.is_empty() {
            request["optional"] = self.parts.iter().filter(|q| q.ticked).map(|q| q.id.as_str()).collect::<Vec<_>>().into();
        }
        if self.exact_versions {
            request["exactVersions"] = json!(true);
        }
        Ok(request)
    }
}

/// One row of the install modal (#986): a step of the install job.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgressStep {
    /// `plan`, `package` or `import`: its icon.
    pub kind: String,
    pub label: String,
    /// A package's version, or the plan's count of packages.
    pub detail: String,
    /// Its size ("12.0 MB"), the bytes so far while it runs ("4.0 MB / 12.0 MB"), or nothing when not known.
    pub size: String,
    /// `pending`, `active`, `done` or `failed`.
    pub state: String,
}

/// The most segments the bar is drawn in: past it, each stands for several steps.
pub const MOST_SEGMENTS: usize = 24;

/// The most steps a job's answer is taken to have: a hostile one draws no more rows than this.
const MOST_STEPS: usize = 128;

/// What the modal over the screen shows while an install job runs (#986), from its `packages.job` answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub job: u64,
    /// "Installing factory.olib".
    pub title: String,
    pub percent: u8,
    /// The step under way: its kind (the icon), "Step 2 of 5 · FM", and its bytes so far when known.
    pub step_kind: String,
    pub step_line: String,
    pub bytes: String,
    /// The bar: each segment's state and how full it is (0 to 1).
    pub segments: Vec<(String, f32)>,
    pub steps: Vec<ProgressStep>,
}

/// "4.0 MB / 12.0 MB", "4.0 MB" with no total known, or nothing before any byte.
fn bytes_text(done: u64, total: u64) -> String {
    let size = super::files::size_text;
    match (done, total) {
        (_, t) if t > 0 => format!("{} / {}", size(done.min(t)), size(t)),
        (0, _) => String::new(),
        (d, _) => size(d),
    }
}

impl Progress {
    /// None for a job with no steps (a listing, a lookup, an engine without #986).
    pub fn from_job(job: u64, state: &Value) -> Option<Progress> {
        let list = state["steps"].as_array().filter(|l| !l.is_empty())?;
        let text = |v: &Value, k: &str| clean(v[k].as_str().unwrap_or_default());
        let number = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0);
        let steps: Vec<ProgressStep> = list
            .iter()
            .take(MOST_STEPS)
            .map(|v| {
                let (state, done, total) = (text(v, "state"), number(v, "doneBytes"), number(v, "totalBytes"));
                let size = match state.as_str() {
                    "active" | "failed" => bytes_text(done, total),
                    _ if total > 0 => super::files::size_text(total),
                    _ => String::new(),
                };
                let detail = if v["kind"] == "plan" { text(v, "detail") } else { text(v, "version") };
                ProgressStep { kind: text(v, "kind"), label: text(v, "label"), detail, size, state }
            })
            .collect();
        let n = steps.len();
        let at = usize::try_from(number(state, "currentStep")).unwrap_or(n).clamp(1, n);
        let current = list.get(at - 1).unwrap_or(&Value::Null);
        let step = steps.get(at - 1);
        let segments = segments(list);
        let title = text(state, "title");
        Some(Progress {
            job,
            title: if title.is_empty() { "Installing".into() } else { format!("Installing {title}") },
            percent: u8::try_from(number(state, "percent").min(100)).unwrap_or(100),
            step_kind: step.map(|s| s.kind.clone()).unwrap_or_default(),
            step_line: format!("Step {at} of {n} · {}", step.map(|s| s.label.as_str()).unwrap_or_default()),
            bytes: if current["state"] == "active" { bytes_text(number(current, "doneBytes"), number(current, "totalBytes")) } else { String::new() },
            segments,
            steps,
        })
    }
}

/// The bar's segments: one a step, or up to `MOST_SEGMENTS` each standing for a run of steps, done when all are, active
/// when one is, failed when one failed; filled by the share of its steps done.
fn segments(list: &[Value]) -> Vec<(String, f32)> {
    let fill = |v: &Value| match v["state"].as_str() {
        Some("done") => 1.0,
        Some("active") => {
            let (done, total) = (v["doneBytes"].as_u64().unwrap_or(0), v["totalBytes"].as_u64().unwrap_or(0));
            if total > 0 { done.min(total) as f32 / total as f32 } else { 0.0 }
        }
        _ => 0.0,
    };
    let per = list.len().div_ceil(MOST_SEGMENTS).max(1);
    list.chunks(per)
        .map(|run| {
            let has = |s: &str| run.iter().any(|v| v["state"] == s);
            let state = if run.iter().all(|v| v["state"] == "done") {
                "done"
            } else if has("failed") {
                "failed"
            } else if has("active") {
                "active"
            } else {
                "pending"
            };
            (state.to_string(), run.iter().map(fill).sum::<f32>() / run.len() as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_job() -> Value {
        const MB: u64 = 1 << 20;
        json!({"state": "running", "title": "factory.olib", "percent": 41, "currentStep": 3, "totalSteps": 4, "audioPaused": true, "steps": [
            {"kind": "plan", "label": "Dependency plan", "version": "", "detail": "2 packages", "totalBytes": 0, "doneBytes": 0, "state": "done"},
            {"kind": "package", "label": "FM", "version": "0.4.1", "detail": "", "totalBytes": 12 * MB, "doneBytes": 12 * MB, "state": "done"},
            {"kind": "package", "label": "Pianos", "version": "1.0.0", "detail": "", "totalBytes": 40 * MB, "doneBytes": 10 * MB, "state": "active"},
            {"kind": "import", "label": "2 Performances & 3 Sounds", "version": "", "detail": "", "totalBytes": 2 * MB, "doneBytes": 0, "state": "pending"},
        ]})
    }

    // #986: the header, the step under way with its bytes, each row's detail and size, and the bar's segments.
    #[test]
    fn an_install_job_shows_its_steps_and_bytes() {
        let p = Progress::from_job(7, &a_job()).unwrap();
        assert_eq!((p.job, p.title.as_str(), p.percent), (7, "Installing factory.olib", 41));
        assert_eq!((p.step_kind.as_str(), p.step_line.as_str(), p.bytes.as_str()), ("package", "Step 3 of 4 · Pianos", "10.0 MB / 40.0 MB"));
        let rows: Vec<String> = p.steps.iter().map(|s| format!("{} {}|{}|{}|{}", s.kind, s.label, s.detail, s.size, s.state)).collect();
        assert_eq!(
            rows,
            [
                "plan Dependency plan|2 packages||done",
                "package FM|0.4.1|12.0 MB|done",
                "package Pianos|1.0.0|10.0 MB / 40.0 MB|active",
                "import 2 Performances & 3 Sounds||2.0 MB|pending"
            ]
        );
        assert_eq!(p.segments, [("done".to_string(), 1.0), ("done".to_string(), 1.0), ("active".to_string(), 0.25), ("pending".to_string(), 0.0)]);
    }

    // A listing has no steps; an unknown total says the bytes alone, none before the first; odd numbers stay in range.
    #[test]
    fn a_job_without_steps_or_with_odd_numbers_is_shown_safely() {
        assert_eq!(Progress::from_job(1, &json!({"state": "running", "progress": {"downloaded": 5, "total": 9}})), None);
        assert_eq!(Progress::from_job(1, &json!({"steps": []})), None);
        assert_eq!((bytes_text(0, 0), bytes_text(3 << 20, 0), bytes_text(9 << 20, 2 << 20)), (String::new(), "3.0 MB".to_string(), "2.0 MB / 2.0 MB".to_string()));
        let odd = json!({"percent": 900, "currentStep": 99, "title": "", "steps": [{"kind": "plan", "label": "Dependency plan\u{0007}", "state": "active"}]});
        let p = Progress::from_job(1, &odd).unwrap();
        assert_eq!((p.title.as_str(), p.percent, p.step_line.as_str(), p.bytes.as_str()), ("Installing", 100, "Step 1 of 1 · Dependency plan", ""));
        let many = json!({"steps": vec![json!({"kind": "package", "label": "P", "state": "pending"}); 10_000]});
        assert_eq!(Progress::from_job(1, &many).map(|p| p.steps.len()), Some(MOST_STEPS), "a hostile answer's rows are bounded");
    }

    // Many steps share the bar's segments: a run is done when all of it is, active when one is.
    #[test]
    fn many_steps_share_the_segments() {
        let step = |state: &str| json!({"kind": "package", "label": "P", "state": state, "totalBytes": 10, "doneBytes": 5});
        let mut list: Vec<Value> = (0..30).map(|_| step("done")).collect();
        list.extend((0..30).map(|_| step("pending")));
        list[31] = step("active");
        let segments = segments(&list);
        assert_eq!(segments.len(), 20, "60 steps, 3 a segment");
        assert_eq!(segments[9], ("done".to_string(), 1.0));
        assert_eq!(segments[10].0, "active");
        assert!((segments[10].1 - 0.5 / 3.0).abs() < 1e-6, "{:?}", segments[10]);
        assert_eq!(segments[19], ("pending".to_string(), 0.0));
        assert!(segments.len() <= MOST_SEGMENTS && super::segments(&list[..24]).len() == 24);
    }

    #[test]
    fn a_key_is_read_in_groups_of_four() {
        assert_eq!(fingerprint("0123456789abcdef"), "0123 4567 89ab cdef");
        assert_eq!(fingerprint(""), "");
    }

    #[test]
    fn the_signer_is_described_as_the_reference_words_it() {
        let s = |status: &str, name: &str| Signer { status: status.into(), key: "0123456789abcdef".into(), key_name: name.into(), ..Default::default() };
        assert_eq!(describe_signer(&s("trusted", "Quill")), "Signed by Quill (0123 4567 89ab cdef), a key you trust");
        assert_eq!(describe_signer(&s("unknown", "")), "Signed by key 0123 4567 89ab cdef, not a key you trust");
        assert_eq!(describe_signer(&s("revoked", "Quill")), "Signed by Quill (0123 4567 89ab cdef), which is revoked");
        assert_eq!(describe_signer(&s("unsigned", "")), "Not signed");
    }

    #[test]
    fn a_key_is_shown_short_or_whole_and_chars_never_split() {
        assert_eq!(fingerprint("abcd"), "abcd");
        assert_eq!(fingerprint("abc"), "abc");
        assert_eq!(fingerprint("a"), "a");
        assert_eq!(fingerprint("é章"), "é章");
        assert_eq!(fingerprint("0123456789abc"), "0123 4567 89ab c");
    }

    #[test]
    fn an_empty_contents_answer_defaults_to_every_field_absent() {
        let i = Install::from_json("a.olib".into(), &json!({}));
        assert_eq!(i.kind, "");
        assert_eq!(i.name, "");
        assert!(i.own, "no kind is not a library, so it goes into the user's own");
        assert!(i.items.is_empty());
        assert!(i.code.is_empty());
        assert_eq!(i.signer.status, "");
        assert_eq!(i.license, "");
        assert!(i.source.is_none());
        assert!(!i.asks, "no code means no unknown code");
    }

    #[test]
    fn a_key_or_field_of_the_wrong_shape_reads_as_absent() {
        // A field that is an object where a string is expected, and arrays that are not arrays.
        let i = Install::from_json("a.olib".into(), &json!({
            "kind": {"nested": true}, "name": 7, "license": ["MIT"], "items": "not-a-list", "code": 3,
            "signer": "not-an-object", "source": "not-an-object",
        }));
        assert_eq!(i.kind, "");
        assert_eq!(i.name, "");
        assert_eq!(i.license, "");
        assert!(i.items.is_empty());
        assert!(i.code.is_empty());
        assert_eq!(i.signer.status, "");
        assert!(i.source.is_none());
    }

    #[test]
    fn a_library_kind_goes_locked_and_a_package_stays_own() {
        let library = Install::from_json("l".into(), &json!({"kind": "library"}));
        assert!(!library.own, "a library goes in as a locked library");
        assert!(!library.package());
        let installable = Install::from_json("s".into(), &json!({"kind": "sound"}));
        assert!(installable.own, "anything not a library is the user's own");
        assert!(!installable.package());
    }

    #[test]
    fn package_is_plugin_or_asset_alone() {
        for kind in ["plugin", "asset"] {
            assert!(Install::from_json("f".into(), &json!({"kind": kind})).package(), "{kind}");
        }
        for kind in ["", "library", "sound", "performance", "setlist"] {
            assert!(!Install::from_json("f".into(), &json!({"kind": kind})).package(), "{kind}");
        }
    }

    #[test]
    fn source_is_none_unless_a_source_object_is_there() {
        let none = Install::from_json("f".into(), &json!({"source": "https://x/y"})).source;
        assert!(none.is_none(), "a source as a string, not an object: none");
        let yes = Install::from_json("f".into(), &json!({"source": {"url": "https://x/y", "revision": "abc"}})).source;
        assert_eq!(yes, Some(("https://x/y".into(), "abc".into())));
        let partial = Install::from_json("f".into(), &json!({"source": {"url": "u"}})).source;
        assert_eq!(partial, Some(("u".into(), "".into())), "a missing revision reads empty, not missing");
    }

    #[test]
    fn install_asks_when_any_code_is_neither_trusted_nor_revoked() {
        let with = |status: &str| Install::from_json("f".into(), &json!({"kind": "plugin", "code": [{"status": status}]}));
        assert!(!with("trusted").asks);
        assert!(!with("revoked").asks);
        for status in ["unknown", "unsigned", "", "missing"] {
            assert!(with(status).asks, "{status}");
        }
    }

    #[test]
    fn items_are_ordered_performances_then_sounds_then_setlists_then_the_rest() {
        let i = Install::from_json("f".into(), &json!({"items": [
            {"kind": "setlist", "id": "sl"}, {"kind": "sound", "id": "s"},
            {"kind": "other", "id": "o"}, {"kind": "performance", "id": "p"},
        ]}));
        let kinds: Vec<&str> = i.items.iter().map(|h| h.kind.as_str()).collect();
        assert_eq!(kinds, ["performance", "sound", "setlist", "other"]);
        assert!(i.items.iter().all(|h| h.ticked), "everything is ticked at first, the user unticks what they do not want");
        assert_eq!(i.items[0].id, "p", "the performance, though last in the reply, is listed first");
    }

    #[test]
    fn rows_offer_the_choice_of_where_outside_a_package_and_name_the_untitled() {
        let i = Install::from_json("f".into(), &json!({"kind": "sound", "name": "Pro", "items": [
            {"kind": "sound", "name": ""}, {"kind": "sound", "name": "Kick"},
        ]}));
        let labels: Vec<String> = i.rows().iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels, ["Untitled", "Kick"], "the list holds the items alone: where it goes and the buttons are outside it");
        assert_eq!(i.choices(), [Choice::Own, Choice::Locked, Choice::Item(0), Choice::Item(1), Choice::Cancel, Choice::Install]);
        assert!(i.own, "the user's own is chosen for a non-library");
        assert!(i.rows()[1].on, "an item is ticked until the user unticks it");
    }

    #[test]
    fn a_package_has_no_choice_of_where_and_unknown_code_renames_install() {
        let p = Install::from_json("f".into(), &json!({"kind": "plugin", "code": [{"status": "unknown", "key": "aa11", "name": "One", "version": "1.0", "platform": "F"}]}));
        assert_eq!(p.choices(), [Choice::ExactVersions, Choice::Cancel, Choice::Install], "no destination for a package, exact-versions toggle and foot");
        assert_eq!(p.install_label(), "Install anyway", "unknown code says Install anyway");
        assert_eq!(p.focused(), Some(Choice::Cancel), "with unknown code the cursor starts on Cancel");
        let known = Install::from_json("f".into(), &json!({"kind": "plugin", "code": [{"status": "trusted"}]}));
        assert_eq!(known.install_label(), "Install");
        assert_eq!(known.focused(), Some(Choice::Install), "else on Install");
    }

    #[test]
    fn info_says_not_signed_and_names_the_archive_when_it_has_one() {
        let anon = Install::from_json("/x/a.olib".into(), &json!({}));
        assert_eq!(anon.title(), "Install an archive");
        assert_eq!(anon.subtitle(), "a.olib  ·  Not signed", "the file and no signer");
        assert!(!anon.details().iter().any(|l| l.text.as_str() == "Plugins"), "no code, no Plugins head");
        let named = Install::from_json("a.olib".into(), &json!({"name": "Hero Pack"}));
        assert_eq!(named.title(), "Install Hero Pack");
    }

    #[test]
    fn info_warns_on_unknown_and_revoked_code_and_lists_the_plugins() {
        let i = Install::from_json("a.olib".into(), &json!({
            "signer": {"status": "trusted", "key_name": "Quill", "key": "0123456789abcdef"},
            "code": [
                {"status": "unknown", "key": "aa11", "name": "One", "version": "1.0", "platform": "FANTOM"},
                {"status": "revoked", "key": "bb22", "name": "Two", "version": "2.0", "platform": "FANTOM"},
                {"status": "unsigned", "key": "", "name": "Three", "version": "3.0", "platform": "FANTOM"},
            ],
            "license": "MIT",
        }));
        let info: Vec<InfoLine> = i.warnings().into_iter().chain(i.details()).collect();
        let texts: Vec<&str> = info.iter().map(|l| l.text.as_str()).collect();
        assert!(i.subtitle().contains("a key you trust"), "the signer is described as trusted");
        assert!(i.warnings().iter().all(|l| l.failed) && i.warnings().len() == 5, "the two warnings and their three builds stay in view: {:?}", i.warnings());
        assert!(texts.iter().any(|t| t.starts_with("These plugins")), "the unknown source is warned");
        assert!(texts.iter().any(|t| t.contains("One 1.0 (FANTOM)")), "the unknown build is named");
        assert!(texts.iter().any(|t| t.contains("unknown key aa11")), "the unknown build names its key");
        assert!(texts.iter().any(|t| t.contains("Three 3.0 (FANTOM)")), "the unsigned build is named");
        assert!(texts.iter().any(|t| t.contains("unsigned")), "an unsigned build says so");
        assert!(texts.iter().any(|t| t.starts_with("Signed by a revoked key")), "the revoked key is warned");
        assert!(texts.iter().any(|t| t.contains("Two 2.0 (FANTOM)")), "the revoked build is singled out");
        assert!(texts.contains(&"Plugins"), "the code is listed under a Plugins head");
        assert!(texts.contains(&"License"), "a license is headed");
    }

    #[test]
    fn request_sends_all_of_it_as_an_empty_list_when_everything_is_chosen() {
        let i = Install::from_json("my.oins".into(), &json!({"kind": "sound", "items": [{"id": "a"}, {"id": "b"}]}));
        let r = i.request().unwrap();
        assert_eq!(r["file"], "my.oins");
        assert_eq!(r["asLibrary"], json!(false));
        assert_eq!(r["items"], json!([]), "all items chosen is sent as the empty list the engine takes as everything");
        assert_eq!(r["acceptUnsignedCode"], json!(false));
    }

    #[test]
    fn request_refuses_when_nothing_is_ticked_but_a_package_never_trips_it() {
        let mut i = Install::from_json("f".into(), &json!({"kind": "sound", "items": [{"id": "a"}, {"id": "b"}]}));
        i.items[0].ticked = false;
        i.items[1].ticked = false;
        assert_eq!(i.request(), Err("Choose at least one item."));
        let p = Install::from_json("f".into(), &json!({"kind": "plugin"}));
        assert!(p.request().is_ok(), "a package holds no items, so nothing to choose is not a refusal");
    }

    #[test]
    fn a_package_with_parts_offers_each_optional_part_it_holds_ticked_and_sends_the_ticked_ones() {
        let mut i = Install::from_json("organ.olib".into(), &json!({"kind": "package", "items": [{"kind": "sound", "id": "init", "name": "Init"}], "parts": [
            {"kind": "library", "role": "required", "id": "o.init", "name": "Init", "items": 1, "installed": 10, "here": true},
            {"kind": "library", "role": "optional", "id": "o.examples", "name": "Examples", "items": 24, "installed": 402113, "here": true},
            {"kind": "library", "role": "optional", "id": "o.more", "name": "More", "items": 2, "installed": 5, "here": false},
        ]}));
        assert!(!i.own, "its libraries go in locked by default");
        assert_eq!(i.parts.len(), 1, "only the optional parts the archive holds are offered");
        let rows = i.rows();
        assert_eq!(rows[0].label.to_string(), "Examples");
        assert!(rows[0].on && rows[0].switch, "on by default, as a checkbox");
        assert!(rows[0].value.to_string().starts_with("24 items, "), "with its item count and size: {}", rows[0].value);
        assert_eq!(i.request().unwrap()["optional"], json!(["o.examples"]));
        i.parts[0].ticked = false;
        assert_eq!(i.request().unwrap()["optional"], json!([]), "unticked, none is sent");
        let plain = Install::from_json("f".into(), &json!({"kind": "sound", "items": [{"id": "a"}]}));
        assert!(plain.request().unwrap().get("optional").is_none(), "an archive without parts sends no optional list");
        let builds = Install::from_json("f".into(), &json!({"kind": "package", "parts": [{"kind": "build", "role": "required"}]}));
        assert!(builds.package() && builds.request().is_ok(), "a package of builds alone has no items to choose");
    }

    #[test]
    fn request_sends_the_ticked_items_only() {
        let mut i = Install::from_json("f".into(), &json!({"kind": "sound", "items": [{"id": "a"}, {"id": "b"}, {"id": "c"}]}));
        i.items[1].ticked = false;
        let r = i.request().unwrap();
        assert_eq!(r["items"], json!(["a", "c"]), "only the ticked ids, in their order");
        assert_eq!(r["asLibrary"], json!(false));
    }

    #[test]
    fn request_sends_as_library_for_a_library_and_accept_unsigned_when_asked() {
        let lib = Install::from_json("f".into(), &json!({"kind": "library", "items": [{"id": "a"}]}));
        let r = lib.request().unwrap();
        assert_eq!(r["asLibrary"], json!(true));
        assert_eq!(r["acceptUnsignedCode"], json!(false));
        let asks = Install::from_json("f".into(), &json!({"kind": "sound", "items": [{"id": "a"}], "code": [{"status": "unknown", "key": "aa11", "name": "One", "version": "1", "platform": "F"}]}));
        assert_eq!(asks.request().unwrap()["acceptUnsignedCode"], json!(true));
    }

    #[test]
    fn displayed_names_are_sanitized_in_rows_and_info() {
        let i = Install::from_json("evil.olib".into(), &json!({
            "kind": "package",
            "name": "Pack\n\u{202E}Evil\u{E0041}",
            "items": [{"kind": "sound", "id": "a", "name": "Bass\n\u{202E}Fake\u{200B}"}],
            "parts": [{"kind": "library", "role": "optional", "id": "p", "name": "Part\t\u{FE0F}One", "items": 1, "installed": 10, "here": true}],
            "code": [{"status": "unknown", "key": "aa11", "name": "Plug\n\u{202E}In\u{3164}", "version": "1.0", "platform": "linux-arm64"}]
        }));
        let rows = i.rows();
        assert_eq!(rows[0].label.to_string(), "Part One");
        assert_eq!(rows[1].label.to_string(), "Bass Fake");
        assert_eq!(i.title(), "Install Pack Evil");
        let info: Vec<String> = i.warnings().into_iter().chain(i.details()).map(|l| l.text.to_string()).collect();
        assert!(info.iter().any(|t| t.contains("Plug In 1.0")), "{info:?}");
        assert!(info.iter().all(|t| !t.contains('\u{202E}') && !t.contains('\u{E0041}') && !t.contains('\u{3164}') && !t.contains('\n')), "{info:?}");
    }

    #[test]
    fn models_for_shows_warning_and_link_only_when_not_installed() {
        let missing = Install::from_json("hammond.olib".into(), &json!({
            "kind": "package",
            "name": "Hammond Models",
            "modelsFor": {
                "id": "org.oscairn.organ",
                "version": "1.0.0",
                "installed": false,
                "warning": "These models are for org.oscairn.organ 1.0.0 or later, which is not installed (available from Oscairn)",
                "repository": "https://packages.oscairn.org",
                "repositoryName": "Oscairn"
            }
        }));
        let info = missing.warnings();
        assert!(info.iter().any(|l| l.failed && l.text.contains("org.oscairn.organ")), "missing plugin warning shown: {info:?}");
        let link = missing.details();
        assert!(link.iter().any(|l| !l.failed && l.text.contains("https://packages.oscairn.org")), "repository link shown: {link:?}");

        let present = Install::from_json("hammond.olib".into(), &json!({
            "kind": "package",
            "name": "Hammond Models",
            "modelsFor": {
                "id": "org.oscairn.organ",
                "version": "1.0.0",
                "installed": true,
                "warning": "",
                "repository": "",
                "repositoryName": ""
            }
        }));
        let info_ok: Vec<InfoLine> = present.warnings().into_iter().chain(present.details()).collect();
        assert!(info_ok.iter().all(|l| !l.failed), "no warning when plugin is already installed: {info_ok:?}");
    }

    fn chooser() -> Install {
        Install::from_json("pack.olib".into(), &json!({"kind": "package", "name": "Pack",
            "items": [{"kind": "performance", "id": "p", "name": "Dawn"}, {"kind": "sound", "id": "s", "name": "Bass"},
                      {"kind": "sound", "id": "x1", "name": "Extra 1", "part": "o.extra"}, {"kind": "sound", "id": "x2", "name": "Extra 2", "part": "o.extra"}],
            "parts": [{"kind": "library", "role": "optional", "id": "o.extra", "name": "Extra", "items": 2, "installed": 5, "here": true}],
            "programs": [{"kind": "plugin", "id": "o.synth", "version": "1.0.0", "name": "Synth"}, {"kind": "app", "id": "o.app", "version": "1.0.0", "name": "App\u{202e}"}]}))
    }

    fn press(i: &mut Install, label: &str) {
        let k = i.rows().iter().position(|r| r.label.as_str() == label).unwrap_or_else(|| panic!("no row {label}"));
        let row = i.content()[k];
        let at = i.choices().iter().position(|c| *c == row).unwrap();
        let _ = i.press(at);
    }

    #[test]
    fn plugins_and_apps_are_chosen_beside_the_items() {
        let mut i = chooser();
        let labels: Vec<String> = i.rows().iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels, ["Extra", "Everything", "Synth", "App", "Dawn", "Bass", "Extra 1", "Extra 2", "Install exact versions"]);
        let all = i.request().unwrap();
        assert!(all.get("programs").is_none() && all["items"] == json!([]), "everything is asked for as before: {all}");
        assert!(all.get("exactVersions").is_none(), "exactVersions defaults off");
        press(&mut i, "Install exact versions");
        assert_eq!(i.request().unwrap()["exactVersions"], json!(true), "toggled on sends exactVersions: true");
        press(&mut i, "Install exact versions");
        assert!(i.request().unwrap().get("exactVersions").is_none(), "toggled back off omits exactVersions");
        // One plugin alone.
        press(&mut i, "Everything");
        assert_eq!(i.request(), Err("Choose at least one item."));
        press(&mut i, "Synth");
        let one = i.request().unwrap();
        assert_eq!((&one["items"], &one["programs"], &one["optional"]), (&json!([]), &json!(["o.synth"]), &json!([])), "no Sounds or Performances with it");
        press(&mut i, "Dawn");
        press(&mut i, "Synth");
        let item = i.request().unwrap();
        assert_eq!((&item["items"], &item["programs"]), (&json!(["p"]), &json!([])));
        press(&mut i, "Everything");
        assert_eq!(i.request().unwrap(), all, "ticked again it is all of it");
    }

    #[test]
    fn an_optional_part_and_its_items_are_ticked_together() {
        let mut i = chooser();
        press(&mut i, "Extra");
        let r = i.request().unwrap();
        assert_eq!((&r["items"], &r["optional"]), (&json!(["p", "s"]), &json!([])), "its items stay behind with it");
        press(&mut i, "Extra 2");
        let r = i.request().unwrap();
        assert_eq!((&r["items"], &r["optional"]), (&json!(["p", "s", "x2"]), &json!(["o.extra"])), "one of them brings the part and not the other");
    }

    // #990: the dial walks the toggle, the rows and the foot; left and right stay within the toggle or the foot, up and
    // down pass them; the view follows the cursor and shows the body's end at the foot.
    #[test]
    fn the_toggle_rows_and_foot_are_walked_without_touch() {
        let mut i = chooser();
        let arrow = |dx: i32, dy: i32| Action::Arrow { dx, dy };
        assert_eq!(i.focused(), Some(Choice::Install), "the cursor starts on Install");
        assert_eq!(i.act(arrow(-1, 0), 3, 9), None);
        assert_eq!(i.focused(), Some(Choice::Cancel));
        i.act(arrow(-1, 0), 3, 9);
        assert_eq!(i.focused(), Some(Choice::Cancel), "left stops at the foot's first");
        i.act(arrow(0, -1), 3, 9);
        assert_eq!(i.focused(), Some(Choice::ExactVersions), "up leaves the foot for the last row");
        assert_eq!(i.first, 6, "the last row is in a view of three");
        assert!(i.rows()[8].cursor && i.rows().iter().filter(|r| r.cursor).count() == 1, "the row draws the cursor");
        i.act(Action::End(-1), 3, 9);
        assert_eq!((i.focused(), i.first), (Some(Choice::Own), 0));
        i.act(arrow(1, 0), 3, 9);
        assert_eq!(i.focused(), Some(Choice::Locked));
        assert_eq!(i.act(Action::Confirm(None), 3, 9), Some(Choice::Locked));
        assert!(!i.own, "a press chooses it");
        i.act(arrow(0, 1), 3, 9);
        assert_eq!(i.focused(), Some(Choice::Part(0)), "down leaves the toggle for the first row");
        i.act(arrow(0, -1), 3, 9);
        assert_eq!(i.focused(), Some(Choice::Locked), "and up goes back to the toggle, on the destination chosen");
        i.act(Action::Move { pane: None, by: -1 }, 3, 9);
        i.act(Action::Move { pane: None, by: 2 }, 3, 9);
        assert_eq!(i.focused(), Some(Choice::Part(0)), "the dial steps through both of the toggle");
        assert_eq!(i.act(Action::Confirm(None), 3, 9), Some(Choice::Part(0)));
        assert!(!i.parts[0].ticked, "a press ticks or unticks the row");
        i.act(Action::End(1), 3, 9);
        assert_eq!((i.focused(), i.first), (Some(Choice::Install), 9), "onto the foot the body shows its end");
        i.act(Action::Move { pane: Some(1), by: -4 }, 3, 9);
        assert_eq!((i.focused(), i.first), (Some(Choice::Install), 5), "the right knob scrolls the body, the cursor stays");
        assert_eq!(i.act(Action::Cancel(None), 3, 9), Some(Choice::Cancel), "Back cancels");
        assert_eq!(i.act(Action::Confirm(None), 3, 9), Some(Choice::Install));
        // An arrow that goes nowhere (a key or a pad that reports no direction) leaves the cursor on the foot, and returns.
        i.act(Action::End(1), 3, 9);
        let at = i.focused();
        assert_eq!(i.act(arrow(0, 0), 3, 9), None);
        assert_eq!(i.focused(), at, "no direction, no move");
    }

    // #990: what it brings and what it needs, each with its pill, and the foot's note.
    #[test]
    fn needs_are_included_installed_or_downloaded() {
        let mut i = Install::from_json("organ.olib".into(), &json!({"kind": "package", "items": [{"kind": "sound", "id": "a", "name": "A"}], "parts": [
            {"kind": "build", "role": "required", "id": "", "name": "", "version": "1.4.0", "here": true},
            {"kind": "build", "role": "required", "id": "", "name": "Other", "version": "1.4.0", "here": false},
            {"kind": "library", "role": "required", "id": "o", "name": "Organ", "here": true},
            {"kind": "assets", "role": "required", "id": "o.ir", "name": "Impulses", "version": "2.0.0", "here": true},
        ], "needs": [
            {"id": "org.reverb", "version": "2.1.0", "state": "installed"},
            {"id": "org.cathedral", "version": "1.2.0", "state": "download"},
        ]}));
        let seen: Vec<(&str, &str, &str)> = i.needs.iter().map(|n| (n.name.as_str(), n.detail.as_str(), n.badge())).collect();
        assert_eq!(seen, [("Plugin builds", "1.4.0", "Included"), ("Impulses", "2.0.0", "Included"), ("org.reverb", "2.1.0", "Installed"), ("org.cathedral", "1.2.0", "Will download")]);
        assert_eq!(i.note(), ("1 package it needs is downloaded first.".into(), false));
        i.needs.push(Need { name: "x".into(), detail: String::new(), state: "missing".into() });
        assert_eq!(i.needs[4].badge(), "Not available");
        assert_eq!(i.note(), ("1 package it needs is not here, and no repository is on to download them from.".into(), true));
        i.message = "Choose at least one item.".into();
        assert_eq!(i.note(), ("Choose at least one item.".into(), true), "why Install did nothing comes first");
        assert_eq!(i.contents_head(), "Contents: 1 Sound");
        let pinned: Vec<&str> = i.needs_shown().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(pinned, ["x", "org.cathedral", "org.reverb"], "the most pressing three pinned");
        let listed: Vec<String> = i.details().iter().map(|l| l.text.to_string()).collect();
        assert!(listed.contains(&"Dependencies".to_string()) && listed.contains(&"Plugin builds 1.4.0: Included".to_string()), "past three, all listed at the end: {listed:?}");
        assert!(Install::from_json("f".into(), &json!({})).needs.is_empty(), "an engine without needs lists none");
    }
}

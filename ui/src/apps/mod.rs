// SPDX-License-Identifier: AGPL-3.0-or-later
//! Apps that run as programs of their own (RFC 0022): their manifests (`app.json`), which app answers an action, and
//! the musician's choice of one where several offer it (step 3). The shell is the host: it keeps the list, decides who
//! answers, and starts that app (`host.rs`). An action no app offers is not shown; one that a single app offers goes to
//! it; where two or more offer it, the musician chooses once and the choice is kept (`apps.json` in the configuration
//! folder), changed on Settings' Apps page. Oscairn's own apps are on the list like any other and get no priority.

#[cfg(unix)]
pub mod host;
pub mod icon;
// shortcut: called only by the tests until the Part page's view toggle opens a plugin's own UI (#393's shell side, #397).
#[cfg_attr(not(test), allow(dead_code))]
pub mod plugin_ui;
pub mod prompt;

/// Held around every process this program starts (`spawn`) and, where recvmsg cannot mark a received descriptor
/// close-on-exec itself (macOS), from an app's descriptor received to its mark (host.rs): no process started meanwhile
/// inherits a descriptor not meant for it (#632).
pub static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Starts `command`: every process this program starts goes through here (a test holds the source to it).
pub fn spawn(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    let _held = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    command.spawn()
}

/// Connects to the engine's socket: every connection this program makes goes through here (the same test). The
/// shell's connection carries every permission, so no process may inherit it: on macOS std makes the socket and marks
/// it close-on-exec in two steps, so both happen under SPAWNING (Linux makes it close-on-exec at once).
#[cfg(unix)]
pub fn connect(path: &Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    #[cfg(not(target_os = "linux"))]
    let _held = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    std::os::unix::net::UnixStream::connect(path)
}

#[cfg(windows)]
pub fn connect(path: &Path) -> std::io::Result<uds_windows::UnixStream> {
    uds_windows::UnixStream::connect(path)
}

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The action the Library's "Add to setlist" asks for: a Performance sent to whoever takes it.
pub const SEND_PERFORMANCE: &str = "oscairn.send.performance";

/// The shell's own Setlist, which takes Performances (ui/src/library/setlist.rs), under the ID its state folder has.
pub const SETLIST: &str = "oscairn.setlist";

/// What the shell asks an app that is already running when its tile on Home is chosen: its window brought forward. One
/// that is not running is started, and asked nothing.
pub const OPEN: &str = "app.open";
/// What the shell asks the launcher (RFC 0030): the cards Home shows, described (docs/rust-ui.md, "The launcher").
pub const HOME: &str = "oscairn.home";
/// Oscairn's own launcher, which answers HOME while no other is chosen.
pub const LAUNCHER: &str = "oscairn.launcher";
/// The answer to OPEN when the person chose not to open it after all (host.rs, let_next_go); any other is its process group's number.
pub const CANCELED: &str = "canceled";

/// The actions the shell's own apps answer, by app, with its name: only those the shell routes through the choice (a
/// built-in offer the shell could not hand to another app would make the choice a lie).
const BUILT_IN: [(&str, &str, &str); 1] = [(SETLIST, "Setlist", SEND_PERFORMANCE)];

/// The most a manifest says that is kept: a hostile one is refused rather than held whole.
const MAX_MANIFEST: u64 = 256 * 1024;
const MAX_LIST: usize = 64;

/// An app's manifest, as much of it as the shell uses (RFC 0022, "The manifest"; hosts/common/rust/src/app_manifest.rs reads
/// the same for the engine's memory reservations).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub folder: PathBuf,
    /// This platform's build; None: it does not run here.
    pub executable: Option<PathBuf>,
    /// The actions it answers: (action, the name a menu shows).
    pub offers: Vec<(String, String)>,
    pub asks: Vec<String>,
    /// What its connection may do (the engine refuses a name it does not know).
    pub permissions: Vec<String>,
    /// Memory in MiB: its reservation and its maximum (0: none declared).
    pub reserve: u64,
    pub maximum: u64,
    /// An update installed beside an earlier version that has not started once yet: its host says how its first start
    /// goes (`apps.started`, `apps.failed`).
    pub trial: bool,
    /// How the engine judged its publisher when installed: `trusted`, `unknown` or `unsigned`; empty for an app not
    /// installed from a package or a record written before the judgment was kept.
    pub signer_status: String,
    /// Its icon's file, a path within its folder (`icon.rs` reads it).
    pub icon: Option<PathBuf>,
    /// Where it draws (`desktop`, `panel`); empty: it does not say.
    pub surfaces: Vec<String>,
    /// The cards it describes for Home, each its own.
    pub cards: Vec<crate::cards::Card>,
    /// A plugin's UI module (`plugin_ui.rs`): the one plugin node its connection reaches; None for an app.
    pub node: Option<u32>,
}

impl Manifest {
    /// Whether it can be shown on `surface`: one that says where it draws and does not name it cannot.
    pub fn draws_on(&self, surface: &str) -> bool {
        self.surfaces.is_empty() || self.surfaces.iter().any(|s| s == surface)
    }
}

/// An installed app that cannot be opened: its package is damaged. Home keeps its tile and says why.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub id: String,
    /// What its package called itself, else its ID.
    pub name: String,
    pub why: String,
}

/// How an installed app's publisher is marked wherever apps are listed: unknown and unsigned publishers are marked,
/// trusted ones and those with no judgment are not.
pub fn publisher_mark(status: &str) -> &'static str {
    match status {
        "unknown" => "unknown publisher",
        "unsigned" => "unsigned",
        _ => "",
    }
}

/// An app's name with its publisher marked, when the engine judged it unknown or unsigned.
pub fn marked_name(name: &str, status: &str) -> String {
    match publisher_mark(status) {
        "" => name.to_string(),
        mark => format!("{name} ({mark})"),
    }
}


/// 1 to 128 letters, digits, dots, hyphens and underscores: an action, a permission.
pub fn named(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
}

/// An app's ID, which names its data folder, log and cgroup: the package rule (core/package/rust/src/rules.rs's
/// `plain_id`), 1 to 64 letters, digits, dots, hyphens and underscores, starting with a letter or digit and not ending in
/// a dot, so never `.`, `..` or a hidden name.
pub fn app_id(s: &str) -> bool {
    let b = s.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_alphanumeric()) && b.len() <= 64 && b.last() != Some(&b'.') && named(s) && !device_name(s)
}

/// Windows' device names (CON, NUL, COM1 ...), which name no folder there whatever follows the first dot: never an
/// app's ID, which names its data folder and log (the engine refuses them at install too).
fn device_name(s: &str) -> bool {
    let first = s.split('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(first.as_str(), "con" | "prn" | "aux" | "nul") || (first.len() == 4 && (first.starts_with("com") || first.starts_with("lpt")) && matches!(first.as_bytes()[3], b'1'..=b'9'))
}

/// This build's platform, as package builds are named (core/package/rust/src/rules.rs).
pub fn platform() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    let cpu = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "other"
    };
    format!("{os}-{cpu}")
}

/// `path` within `folder` only: no absolute paths, no way out, and no link on the way, which could lead anywhere.
pub(crate) fn inside(folder: &Path, path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    let out = p.is_absolute() || path.starts_with('~') || path.starts_with('\\') || p.components().any(|c| !matches!(c, std::path::Component::Normal(_)));
    let mut at = folder.to_path_buf();
    let link = !out && p.components().any(|c| {
        at.push(c);
        at.is_symlink()
    });
    (!out && !link).then_some(at)
}

/// The manifest in `folder`, or what is wrong with it. Nothing in it is trusted: sizes, names and paths are checked.
pub fn read(folder: &Path) -> Result<Manifest, String> {
    let file = folder.join("app.json");
    let meta = std::fs::symlink_metadata(&file).map_err(|_| format!("no app.json in {}", folder.display()))?;
    if !meta.is_file() {
        return Err(format!("no app.json in {}", folder.display()));
    }
    if meta.len() > MAX_MANIFEST {
        return Err("app.json is too large".into());
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("app.json: {e}"))?;
    let doc: Value = serde_json::from_str(&text).map_err(|_| "app.json is not a JSON object".to_string())?;
    if !doc.is_object() {
        return Err("app.json is not a JSON object".into());
    }
    if doc["format"] != "oscairn.app" || doc["version"] != 1 {
        return Err("app.json is not a version 1 app manifest".into());
    }
    let id = doc["id"].as_str().filter(|s| app_id(s)).ok_or("an app's id is 1 to 64 letters, digits, dots, hyphens and underscores, beginning with a letter or digit and not ending in a dot")?;
    let name = doc["name"].as_str().filter(|s| !s.trim().is_empty() && s.chars().count() <= 64).ok_or("an app's name is 1 to 64 characters")?;
    let mut m = Manifest { id: id.into(), name: name.into(), version: doc["appVersion"].as_str().unwrap_or_default().chars().take(64).collect(), folder: folder.into(), ..Default::default() };
    if let Some(path) = doc["builds"][platform()].as_str().filter(|p| !p.is_empty()) {
        m.executable = Some(inside(folder, path).ok_or("an app's build is a path within its folder, not a link")?);
    }
    let list = |key: &str| doc[key].as_array().map_or(&[][..], Vec::as_slice);
    if list("offers").len() > MAX_LIST || list("asks").len() > MAX_LIST || list("permissions").len() > MAX_LIST {
        return Err(format!("an app lists at most {MAX_LIST} offers, asks and permissions"));
    }
    for o in list("offers") {
        let action = o["action"].as_str().filter(|a| named(a)).ok_or("an offer names its action")?;
        let label = o["name"].as_str().unwrap_or(action).chars().take(64).collect();
        m.offers.push((action.into(), label));
    }
    m.asks = list("asks").iter().filter_map(Value::as_str).filter(|a| named(a)).map(String::from).collect();
    m.permissions = list("permissions").iter().filter_map(Value::as_str).filter(|p| named(p)).map(String::from).collect();
    m.icon = doc["icon"].as_str().filter(|p| !p.is_empty()).and_then(|p| inside(folder, p));
    m.surfaces = list("surfaces").iter().filter_map(Value::as_str).filter(|s| named(s)).take(MAX_LIST).map(String::from).collect();
    m.cards = crate::cards::read(&doc["cards"]);
    m.cards.iter_mut().for_each(|c| c.app = m.id.clone());
    m.reserve = doc["memory"]["reserve"].as_u64().unwrap_or(0);
    m.maximum = doc["memory"]["max"].as_u64().unwrap_or(0);
    Ok(m)
}

/// The apps in `folder`'s subfolders that hold an `app.json`, by ID; one that cannot be read is left out and said on
/// stderr. An ID found twice, in any case, keeps the first folder (by name).
pub fn find(folder: &Path) -> Vec<Manifest> {
    let Ok(entries) = std::fs::read_dir(folder) else { return vec![] };
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.join("app.json").is_file()).collect();
    dirs.sort();
    let mut out: Vec<Manifest> = Vec::new();
    for dir in dirs.into_iter().take(1024) {
        match read(&dir) {
            // In any case: a volume that ignores case (macOS's) gives two such IDs one data folder.
            Ok(m) if !out.iter().any(|o| o.id.eq_ignore_ascii_case(&m.id)) => out.push(m),
            Ok(m) => eprintln!("oscairn-ui: the app {} in {} is there already", m.id, dir.display()),
            Err(e) => eprintln!("oscairn-ui: the app in {}: {e}", dir.display()),
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Whether version `a` is older than `b`, as the engine compares them (core/control/rust/src/files/repository.rs's `older`): by
/// the parts between dots, hyphens and pluses, numbers by value and before words, a missing part as 0.
fn older(a: &str, b: &str) -> bool {
    let (x, y): (Vec<&str>, Vec<&str>) = (a.split(['.', '-', '+']).collect(), b.split(['.', '-', '+']).collect());
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or("0"), y.get(i).copied().unwrap_or("0"));
        let number = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        match (number(p), number(q)) {
            (true, true) => {
                let (p, q) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                if p.len() != q.len() {
                    return p.len() < q.len();
                }
                if p != q {
                    return p < q;
                }
            }
            (pn, qn) if pn != qn => return pn,
            _ if p != q => return p < q,
            _ => {}
        }
    }
    false
}

/// The apps the engine installed from packages, as its package records name them (`packages.json` in the data folder
/// `data`, RFC 0022 "Packaging"): each app part for this platform names a version, whose build is
/// `Apps/<id>@<version>/<platform>/`, complete once the engine has written its `installed.json`. Where several
/// packages carry one app, the newest version any of them names is the app (another package naming an older one takes
/// nothing from an update), with that record's grants, never what its app.json asks (an update asking for more is
/// refused at install until the person confirms); it is on trial while another complete version is kept. A version no
/// record names is not an app; one that is damaged (cut short, its app.json unreadable or naming another ID or version
/// than its record) is a fault.
pub fn installed(data: &Path) -> (Vec<Manifest>, Vec<Fault>) {
    let file = data.join("packages.json");
    let doc = std::fs::metadata(&file).ok().filter(|m| m.len() <= 16 << 20).and_then(|_| std::fs::read_to_string(&file).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok());
    // Each app's newest recorded version and its grants, by ID.
    let mut newest: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let parts = doc.iter().flat_map(|d| d["packages"].as_array().into_iter().flatten()).flat_map(|r| r["parts"].as_array().into_iter().flatten());
    for q in parts.filter(|q| q["kind"] == "app" && q["platform"].as_str() == Some(platform().as_str())).take(4096) {
        let (Some(id), Some(version)) = (q["id"].as_str().filter(|i| app_id(i)), q["version"].as_str().filter(|v| app_id(v))) else { continue };
        let granted: Vec<String> = q["permissions"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|p| named(p)).take(MAX_LIST).map(String::from).collect();
        if newest.get(id).is_none_or(|(v, _)| older(v, version)) {
            newest.insert(id.into(), (version.into(), granted));
        }
    }
    let store = data.join("Apps");
    let mut out: Vec<Manifest> = Vec::new();
    let mut faults: Vec<Fault> = Vec::new();
    for (id, (version, granted)) in newest {
        let record = store.join(format!("{id}@{version}")).join("installed.json");
        if out.iter().any(|o| o.id.eq_ignore_ascii_case(&id)) {
            continue;
        }
        let said = std::fs::metadata(&record)
            .ok()
            .filter(|m| m.is_file() && m.len() <= 64 * 1024)
            .and_then(|_| std::fs::read_to_string(&record).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .unwrap_or_default();
        let status = said["status"].as_str().filter(|s| matches!(*s, "trusted" | "unknown" | "unsigned")).unwrap_or_default().to_string();
        let folder = store.join(format!("{id}@{version}")).join(platform());
        // Another complete version of it kept: this one has not started once yet.
        let trial = std::fs::read_dir(&store).into_iter().flatten().filter_map(Result::ok).any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.rsplit_once('@').is_some_and(|(i, v)| i == id && v != version) && e.path().join("installed.json").is_file()
        });
        let why = match read(&folder) {
            _ if !record.is_file() => "Its package is not complete.".to_string(),
            Ok(m) if m.id != id || m.version != version => format!("Its package holds another app than {id} {version}."),
            Ok(m) => {
                out.push(Manifest { trial, permissions: granted, signer_status: status, ..m });
                continue;
            }
            // Not `read`'s own words, which name folders: those are for the log.
            Err(e) => {
                eprintln!("oscairn-ui: the app in {}: {e}", folder.display());
                "Its package is damaged.".into()
            }
        };
        let name = said["name"].as_str().filter(|n| !n.trim().is_empty()).map_or(id.clone(), |n| n.chars().take(64).collect());
        faults.push(Fault { id, name, why });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    (out, faults)
}

/// Where apps are looked for: `OSCAIRN_APPS` when set (tests, a developer's folder), else `Apps/` beside this program,
/// else `share/oscairn/apps` beside its `bin`, as hosts/common/rust/src/app_manifest.rs's `apps_folder`.
pub fn folder() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OSCAIRN_APPS").filter(|d| !d.is_empty()) {
        return Some(dir.into());
    }
    let exe = std::env::current_exe().ok()?;
    let bin = exe.parent()?;
    Some(if bin.join("Apps").is_dir() { bin.join("Apps") } else { bin.parent()?.join("share/oscairn/apps") })
}

/// One app that offers an action.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub app: String,
    /// The app's name, as the chooser lists it.
    pub name: String,
    /// The shell's own app, answered in this process.
    pub built_in: bool,
    /// How the engine judged the publisher when installed (see `Manifest::signer_status`).
    pub signer_status: String,
}

impl Offer {
    /// Its name as choosers list it, with an unknown or unsigned publisher marked.
    pub fn label(&self) -> String {
        marked_name(&self.name, &self.signer_status)
    }
}

/// Who answers an action.
#[derive(Clone, Debug, PartialEq)]
pub enum Answerer {
    /// No app offers it: it is not shown.
    None,
    One(Offer),
    /// Several do and none is chosen: the musician chooses (and the choice is kept).
    Choose(Vec<Offer>),
}

/// The apps known and the musician's choices: what decides who answers.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    pub apps: Vec<Manifest>,
    /// The installed apps whose package is damaged.
    pub faults: Vec<Fault>,
    /// The choice per action, by app ID.
    pub defaults: BTreeMap<String, String>,
    /// Where the choices are kept (`apps.json` in the configuration folder); None: not kept.
    file: Option<PathBuf>,
}

impl Registry {
    /// The apps in `apps` and the choices kept in `config`'s `apps.json`.
    pub fn load(apps: Option<&Path>, config: Option<&Path>) -> Registry {
        let file = config.map(|c| c.join("apps.json"));
        let mut defaults = BTreeMap::new();
        let doc = file.as_ref().filter(|f| std::fs::metadata(f).is_ok_and(|m| m.len() <= MAX_MANIFEST)).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if let Some(map) = doc.as_ref().and_then(|d| d["defaults"].as_object()) {
            for (action, app) in map.iter().take(1024) {
                if let Some(app) = app.as_str().filter(|a| app_id(a) && named(action)) {
                    defaults.insert(action.clone(), app.to_string());
                }
            }
        }
        Registry { apps: apps.map(find).unwrap_or_default(), faults: vec![], defaults, file }
    }

    /// With the apps installed in the data folder `data` (see `installed`): one installed under an ID found in the
    /// folder too (an update of a built-in app) is the one kept.
    pub fn with_installed(mut self, data: Option<&Path>) -> Registry {
        let (mut apps, faults) = data.map(installed).unwrap_or_default();
        apps.extend(self.apps.into_iter().filter(|m| !apps.iter().any(|i| i.id.eq_ignore_ascii_case(&m.id))).collect::<Vec<_>>());
        apps.sort_by(|a, b| a.id.cmp(&b.id));
        self.apps = apps;
        // One found in the folder too still opens, from there.
        self.faults = faults.into_iter().filter(|f| self.app(&f.id).is_none()).collect();
        self
    }

    /// As `load`, from where the shell finds them, with the apps installed in the data folder.
    pub fn found() -> Registry {
        Registry::load(folder().as_deref(), crate::settings::config_dir().as_deref()).with_installed(crate::settings::data_dir().as_deref())
    }

    pub fn app(&self, id: &str) -> Option<&Manifest> {
        self.apps.iter().find(|m| m.id == id)
    }

    /// Every app that offers `action`: the shell's own first, then the others by ID. An app with no build for this
    /// platform cannot answer, so it is not one.
    pub fn offers(&self, action: &str) -> Vec<Offer> {
        let mut out: Vec<Offer> = BUILT_IN.iter().filter(|b| b.2 == action).map(|b| Offer { app: b.0.into(), name: b.1.into(), built_in: true, signer_status: String::new() }).collect();
        for m in self.apps.iter().filter(|m| m.executable.is_some()) {
            if !out.iter().any(|o| o.app == m.id) && m.offers.iter().any(|o| o.0 == action) {
                out.push(Offer { app: m.id.clone(), name: m.name.clone(), built_in: false, signer_status: m.signer_status.clone() });
            }
        }
        out
    }

    /// Who answers `action`: the one app that offers it, else the one chosen while it still offers it, else a choice.
    pub fn answerer(&self, action: &str) -> Answerer {
        let mut offers = self.offers(action);
        if offers.len() <= 1 {
            return offers.pop().map_or(Answerer::None, Answerer::One);
        }
        match self.defaults.get(action).and_then(|d| offers.iter().find(|o| o.app == *d)) {
            Some(o) => Answerer::One(o.clone()),
            None => Answerer::Choose(offers),
        }
    }

    /// The actions two or more apps offer: those a choice is made for.
    pub fn contested(&self) -> Vec<String> {
        let mut actions: Vec<String> = BUILT_IN.iter().map(|b| b.2.to_string()).collect();
        actions.extend(self.apps.iter().flat_map(|m| m.offers.iter().map(|o| o.0.clone())));
        actions.sort();
        actions.dedup();
        actions.retain(|a| self.offers(a).len() > 1);
        actions
    }

    /// The musician chose `app` for `action` (None: ask each time). Kept at once, the file replaced whole.
    pub fn choose(&mut self, action: &str, app: Option<&str>) -> Result<(), String> {
        // The file is the one record of the choices: the Library and Settings each hold a Registry, so this one's copy
        // is read again first and only this action changes, never another screen's choice made meanwhile.
        if let Some(file) = &self.file {
            self.defaults = Registry::load(None, file.parent()).defaults;
        }
        match app {
            Some(app) => self.defaults.insert(action.into(), app.into()),
            None => self.defaults.remove(action),
        };
        let file = self.file.as_ref().ok_or("there is no configuration folder")?;
        let text = serde_json::to_string_pretty(&json!({"defaults": self.defaults})).unwrap_or_default() + "\n";
        crate::settings_look::write_atomic(file, &text).map_err(|e| format!("{} cannot be written: {e}", file.display()))
    }
}

/// An action's name for people: the menu name an offer gives it, else the words of its ID.
pub fn action_name(registry: &Registry, action: &str) -> String {
    if action == SEND_PERFORMANCE {
        return "Add to setlist".into();
    }
    registry.apps.iter().flat_map(|m| m.offers.iter()).find(|o| o.0 == action).map(|o| o.1.clone()).unwrap_or_else(|| action.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-apps-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn app(root: &Path, folder: &str, manifest: Value) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
        dir
    }

    fn setlist_app(id: &str, name: &str) -> Value {
        json!({"format": "oscairn.app", "version": 1, "id": id, "name": name, "appVersion": "1.0.0",
            "builds": {platform(): "bin/app"}, "offers": [{"action": SEND_PERFORMANCE, "name": "Add to setlist"}],
            "permissions": ["play", "library"], "memory": {"reserve": 40, "max": 120}})
    }

    #[test]
    fn an_icon_is_a_file_of_the_apps_own_folder() {
        let root = temp("icon-place");
        for (icon, own) in [("icon.svg", true), ("art/icon.svg", true), ("../icon.svg", false), ("/etc/icon.svg", false), ("~/icon.svg", false), ("", false)] {
            let mut m = setlist_app("com.example.gig", "Gig");
            m["icon"] = json!(icon);
            let dir = app(&root, "gig", m);
            assert_eq!(read(&dir).unwrap().icon, own.then(|| dir.join(icon)), "{icon}");
        }
    }

    /// The apps the engine installed, as its package records name them (`packages.json`), each from its version's
    /// folder in the store (`Apps/<id>@<version>/<platform>/`, complete once `installed.json` is there): its grants are
    /// the record's, never its app.json's; on trial while an earlier version is kept; it takes the place of a built-in
    /// app of its ID. A version no record names, one cut short, or one whose app.json names another app is not an app.
    #[test]
    fn installed_apps_are_the_records_with_the_records_grants_and_take_a_built_in_apps_place() {
        let root = temp("installed");
        let store = root.join("Apps");
        let version = |id: &str, v: &str, complete: bool| {
            let mut m = setlist_app(id, "Gig");
            m["appVersion"] = json!(v);
            m["permissions"] = json!(["play", "library", "system"]);
            let dir = app(&store.join(format!("{id}@{v}")), &platform(), m);
            if complete {
                std::fs::write(dir.parent().unwrap().join("installed.json"), "{}").unwrap();
            }
        };
        let record = |apps: &[(&str, &str)]| {
            let parts: Vec<Value> = apps.iter().map(|(id, v)| json!({"kind": "app", "id": id, "version": v, "platform": platform(), "permissions": ["library"]})).collect();
            let doc = json!({"format": "oscairn.packages", "version": 2, "packages": [{"id": "p", "kind": "package", "parts": parts}]});
            std::fs::write(root.join("packages.json"), doc.to_string()).unwrap();
        };
        version("com.example.gig", "1.9.0", true);
        assert!(installed(&root).0.is_empty(), "no record names it");
        record(&[("com.example.gig", "1.9.0")]);
        assert_eq!(installed(&root).0.iter().map(|m| (m.version.as_str(), m.trial)).collect::<Vec<_>>(), [("1.9.0", false)]);
        version("com.example.gig", "1.10.0", true);
        version("com.example.gig", "2.0.0", false); // cut short: no installed.json
        version("com.example.unrecorded", "1.0.0", true);
        app(&store.join("com.example.liar@1.0.0"), &platform(), setlist_app("com.example.other", "Liar"));
        std::fs::write(store.join("com.example.liar@1.0.0/installed.json"), "{}").unwrap();
        record(&[("com.example.gig", "1.10.0"), ("com.example.liar", "1.0.0")]);
        let (found, _) = installed(&root);
        assert_eq!(found.iter().map(|m| (m.id.as_str(), m.version.as_str(), m.trial)).collect::<Vec<_>>(), [("com.example.gig", "1.10.0", true)]);
        assert_eq!(found[0].folder, store.join("com.example.gig@1.10.0").join(platform()));
        assert_eq!(found[0].permissions, ["library"], "the record's grants, not what its app.json asks");
        assert_eq!(found[0].signer_status, "", "a legacy record without status has no judgment");
        assert_eq!(marked_name(&found[0].name, &found[0].signer_status), "Gig", "a legacy record is not marked unknown or unsigned");
        // Two packages carrying the app, the one naming the older version first: the newest named is the app.
        record(&[("com.example.gig", "1.9.0"), ("com.example.gig", "1.10.0")]);
        assert_eq!(installed(&root).0.iter().map(|m| (m.version.as_str(), m.trial)).collect::<Vec<_>>(), [("1.10.0", true)], "the newest any record names");
        record(&[("com.example.gig", "2.0.0")]);
        assert!(installed(&root).0.is_empty(), "a record naming a version cut short names no app");
        record(&[("com.example.gig", "1.10.0")]);
        // Beside the built-in folder: the installed one is the app of its ID.
        let builtin = root.join("builtin");
        app(&builtin, "gig", setlist_app("com.example.gig", "Built-in Gig"));
        app(&builtin, "other", setlist_app("com.example.second", "Second"));
        let r = Registry::load(Some(&builtin), None).with_installed(Some(&root));
        assert_eq!(r.apps.iter().map(|m| (m.id.as_str(), m.name.as_str())).collect::<Vec<_>>(), [("com.example.gig", "Gig"), ("com.example.second", "Second")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Nothing in an app's folder is read or started through a link: not its manifest, its program or its icon, nor in a
    /// linked folder. The app's folder may be one (a developer's).
    #[cfg(unix)]
    #[test]
    fn links_in_an_apps_folder_are_not_followed() {
        use std::os::unix::fs::symlink;
        let root = temp("links");
        let mut doc = setlist_app("com.example.gig", "Gig");
        doc["icon"] = json!("icon.svg");
        let dir = app(&root, "gig", doc.clone());
        let write = |doc: &Value| std::fs::write(dir.join("app.json"), doc.to_string()).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(root.join("outside/file"), "x").unwrap();
        std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
        symlink(&dir, root.join("developers")).unwrap();
        let m = read(&root.join("developers")).unwrap();
        assert!(m.icon.is_some() && m.executable.is_some());
        std::fs::remove_file(dir.join("icon.svg")).unwrap();
        symlink(root.join("outside/file"), dir.join("icon.svg")).unwrap();
        assert_eq!(read(&dir).unwrap().icon, None);
        symlink(root.join("outside"), dir.join("bin")).unwrap();
        symlink(root.join("outside/file"), dir.join("program")).unwrap();
        for path in ["program", "bin/file"] {
            doc["builds"] = json!({platform(): path});
            write(&doc);
            assert!(read(&dir).is_err_and(|e| e.contains("not a link")), "{path}");
        }
        doc["builds"] = json!({});
        write(&doc);
        assert!(read(&dir).is_ok());
        std::fs::rename(dir.join("app.json"), root.join("outside/app.json")).unwrap();
        symlink(root.join("outside/app.json"), dir.join("app.json")).unwrap();
        assert!(read(&dir).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn installed_apps_carry_the_engines_publisher_judgment_and_mark_only_unknown_or_unsigned() {
        let root = temp("judgment");
        let store = root.join("Apps");
        let mut parts = Vec::new();
        for (id, name, record) in [
            ("com.example.trusted", "Trusted", json!({"status": "trusted"})),
            ("com.example.unknown", "Unknown", json!({"status": "unknown"})),
            ("com.example.unsigned", "Unsigned", json!({"status": "unsigned"})),
            ("com.example.legacy", "Legacy", json!({})),
        ] {
            app(&store.join(format!("{id}@1.0.0")), &platform(), setlist_app(id, name));
            std::fs::write(store.join(format!("{id}@1.0.0")).join("installed.json"), record.to_string()).unwrap();
            parts.push(json!({"kind": "app", "id": id, "version": "1.0.0", "platform": platform(), "permissions": ["library"]}));
        }
        let doc = json!({"format": "oscairn.packages", "version": 2, "packages": [{"id": "p", "kind": "package", "parts": parts}]});
        std::fs::write(root.join("packages.json"), doc.to_string()).unwrap();
        let (found, _) = installed(&root);
        assert_eq!(
            found.iter().map(|m| (m.id.as_str(), m.signer_status.as_str(), marked_name(&m.name, &m.signer_status))).collect::<Vec<_>>(),
            [
                ("com.example.legacy", "", "Legacy".to_string()),
                ("com.example.trusted", "trusted", "Trusted".to_string()),
                ("com.example.unknown", "unknown", "Unknown (unknown publisher)".to_string()),
                ("com.example.unsigned", "unsigned", "Unsigned (unsigned)".to_string()),
            ]
        );
        let r = Registry::default().with_installed(Some(&root));
        assert_eq!(
            r.offers(SEND_PERFORMANCE).iter().map(Offer::label).collect::<Vec<_>>(),
            ["Setlist", "Legacy", "Trusted", "Unknown (unknown publisher)", "Unsigned (unsigned)"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What starts a process or makes a descriptor in two steps (macOS: made, then marked close-on-exec), each of which
    /// must go through `spawn` or `connect` or happen under SPAWNING: a method call on a `Command` (`.spawn()`,
    /// `.output()`, `.status()`) or the same named as a path (`Command::spawn(&mut c)`, a `let f = Command::spawn`), a
    /// `Command` renamed by `use`, libc's fork, exec, posix_spawn and system, and the sockets and pipes std makes in two
    /// steps there. Comments are not read; spaces are ignored.
    fn unguarded(line: &str) -> bool {
        const FORMS: &[&str] = &[
            ".spawn()", ".output()", ".status()", "Command::spawn", "Command::output", "Command::status", "Command>::spawn",
            "Command>::output", "Command>::status", "CommandExt::exec", ".exec()", "fork(", "libc::exec", "execv(", "execve(",
            "execvp(", "execl(", "execle(", "execlp(", "posix_spawn", "libc::system(", "UnixStream::connect",
            "UnixStream::pair", "UnixListener::bind", "UnixDatagram::pair", "UnixDatagram::bind", "UnixDatagram::unbound", "io::pipe(", "libc::pipe", "libc::socket",
        ];
        let code = line.split("//").next().unwrap_or_default();
        let tight: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        FORMS.iter().any(|f| tight.contains(f)) || code.contains("Command as ")
    }

    #[test]
    fn the_spawn_check_catches_every_form() {
        for planted in [
            "let child = Command::spawn(&mut c)?;",
            "let child = std::process::Command::spawn ( &mut c );",
            "let start = std::process::Command::spawn; start(&mut c)",
            "let mut c = std::process::Command::new(\"x\"); let child = c.spawn();",
            "Command::new(\"x\").output()",
            "c.status ()",
            "<Command>::spawn(&mut c)",
            "use std::process::Command as Cmd;",
            "let pid = unsafe { libc::fork() };",
            "unsafe { libc::execvp(p, a) };",
            "libc::posix_spawn(&mut pid, path, null(), null(), argv, envp)",
            "let s = UnixStream::connect(&path)?;",
            "let (r, w) = std::io::pipe()?;",
            "let (a, b) = UnixDatagram::pair()?;",
            "let s = UnixDatagram::unbound()?;",
            "let s = std::os::unix::net::UnixDatagram::bind(&path)?;",
        ] {
            assert!(unguarded(planted), "missed: {planted}");
        }
        for fine in ["thread::Builder::new().spawn(move || run())", "std::thread::spawn(f)", "self.status(&params)", "// c.spawn() in a comment",
            "pub fn inherited() -> Option<UnixDatagram> {"] {
            assert!(!unguarded(fine), "not a start: {fine}");
        }
    }

    /// The close-on-exec gap (#632): on macOS a descriptor is made, then marked close-on-exec, so a process started in
    /// between inherits it. Every process this program starts is started through `spawn`, and every engine connection
    /// made through `connect`, both under SPAWNING. Not read: code built only for tests (it never runs in the shell):
    /// `tests.rs` and `tests/` (`#[cfg(test)] mod tests;` in lib.rs), `theme/tests.rs` (in theme.rs), `embed/tests.rs` (in embed.rs), and a file's
    /// `#[cfg(test)] (pub) mod tests { ... }`. The only lines allowed are in EXEMPT, each found exactly once.
    /// shortcut: the crates the UI links start processes and make descriptors of their own that this cannot see.
    #[test]
    fn every_process_is_started_through_spawn() {
        const TEST_ONLY: &[&str] = &["tests.rs", "tests", "theme/tests.rs", "embed/tests.rs"];
        // The guarded forms themselves: the one spawn, the one connect, and the one pipe, made under the lock.
        const EXEMPT: &[(&str, &str)] =
            &[("apps/mod.rs", "command.spawn()"), ("apps/mod.rs", "std::os::unix::net::UnixStream::connect(path)"),
            ("apps/mod.rs", "uds_windows::UnixStream::connect(path)"),
            ("logs.rs", "std::io::pipe()")];
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for (declared, by) in [("lib.rs", "#[cfg(test)]\nmod tests;"), ("theme.rs", "#[cfg(test)]\nmod tests;"), ("embed.rs", "#[cfg(test)]\nmod tests;")] {
            // A Windows checkout may have CRLF line ends.
            assert!(std::fs::read_to_string(src.join(declared)).unwrap().replace("\r\n", "\n").contains(by),"{declared} declares its tests for tests only");
        }
        fn walk(src: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
            for e in std::fs::read_dir(dir).unwrap().filter_map(Result::ok) {
                let p = e.path();
                let relative = p.strip_prefix(src).unwrap().to_string_lossy().replace('\\', "/");
                if TEST_ONLY.contains(&relative.as_str()) {
                    continue;
                }
                if p.is_dir() {
                    walk(src, &p, found);
                } else if relative.ends_with(".rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    let mut lines = text.lines().peekable();
                    while let Some(line) = lines.next() {
                        // A test module, from `#[cfg(test)]` to the first `}` at the line's start: its contents are
                        // indented, so this ends it no later (a `}` in a string there only ends it early: read, not missed).
                        if line == "#[cfg(test)]" && lines.peek().is_some_and(|l| l.starts_with("mod tests {") || l.starts_with("pub mod tests {")) {
                            lines.by_ref().take_while(|l| *l != "}").for_each(drop);
                        } else if unguarded(line) {
                            found.push((relative.clone(), line.trim().to_string()));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(&src, &src, &mut found);
        for (file, line) in EXEMPT {
            let at = found.iter().filter(|(f, l)| f == file && l.contains(line)).count();
            assert_eq!(at, 1, "{file}: {line} is exempt where it is, once");
        }
        found.retain(|(f, l)| !EXEMPT.iter().any(|(file, line)| f == file && l.contains(line)));
        let found: Vec<String> = found.iter().map(|(f, l)| format!("{f}: {l}")).collect();
        assert!(found.is_empty(), "started or made other than through apps::spawn and apps::connect:\n{}", found.join("\n"));
    }

    /// The engine connection is made under SPAWNING on macOS: a spawn under way holds it off.
    #[cfg(all(unix, not(target_os = "linux")))]
    #[test]
    fn a_connection_is_made_under_the_spawn_lock() {
        let dir = temp("connect");
        let path = dir.join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let held = SPAWNING.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let p = path.clone();
        std::thread::spawn(move || tx.send(connect(&p).map(|s| {
            use std::os::fd::AsRawFd;
            // SAFETY: reads the descriptor's flags, the stream's own.
            unsafe { libc::fcntl(s.as_raw_fd(), libc::F_GETFD) & libc::FD_CLOEXEC }
        })));
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "connected while a spawn held the lock");
        drop(held);
        let cloexec = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
        assert_ne!(cloexec, 0, "close-on-exec when the lock is let go");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_is_read_as_the_engine_reads_it() {
        let root = temp("read");
        let dir = app(&root, "stepper", setlist_app("com.example.stepper", "Stepper"));
        let m = read(&dir).unwrap();
        assert_eq!((m.id.as_str(), m.name.as_str(), m.version.as_str()), ("com.example.stepper", "Stepper", "1.0.0"));
        assert_eq!(m.executable, Some(dir.join("bin/app")));
        assert_eq!(m.offers, [(SEND_PERFORMANCE.to_string(), "Add to setlist".to_string())]);
        assert_eq!(m.permissions, ["play", "library"]);
        assert_eq!((m.reserve, m.maximum), (40, 120));
    }

    #[test]
    fn an_id_found_twice_in_any_case_keeps_the_first_folder() {
        let root = temp("twice");
        app(&root, "a", setlist_app("com.example.gig", "Gig"));
        app(&root, "b", setlist_app("COM.Example.Gig", "Other"));
        let found = find(&root);
        assert_eq!(found.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Gig"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_hostile_manifest_is_refused_and_never_panics() {
        let root = temp("hostile");
        let base = setlist_app("com.example.x", "X");
        let mut cases: Vec<Value> = vec![json!([]), json!("x"), json!({}), json!({"format": "oscairn.app", "version": 2, "id": "a", "name": "A"})];
        for (key, value) in [
            ("id", json!("")),
            ("id", json!("../up")),
            ("id", json!("..")),
            ("id", json!(".")),
            ("id", json!(".hidden")),
            ("id", json!("nul.example")), // a device name on Windows
            ("id", json!("COM1")),
            ("id", json!("com.example.")),
            ("id", json!("x".repeat(65))),
            ("id", json!(7)),
            ("name", json!("   ")),
            ("name", json!("n".repeat(65))),
            ("builds", json!({platform(): "/bin/sh"})),
            ("builds", json!({platform(): "../../bin/sh"})),
            ("builds", json!({platform(): "bin/../../sh"})),
            ("builds", json!({platform(): "~/sh"})),
            ("offers", json!([{"action": ""}])),
            ("offers", json!([{"action": "a b"}])),
            ("offers", Value::Array(vec![json!({"action": "a"}); MAX_LIST + 1])),
            ("permissions", Value::Array(vec![json!("play"); MAX_LIST + 1])),
        ] {
            let mut doc = base.clone();
            doc[key] = value;
            cases.push(doc);
        }
        for (i, case) in cases.iter().enumerate() {
            let dir = app(&root, &format!("case{i}"), case.clone());
            assert!(read(&dir).is_err(), "case {i} is refused: {case}");
        }
        // Not JSON at all, and too large.
        let dir = root.join("garbage");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), b"\xff\xfe{").unwrap();
        assert!(read(&dir).is_err());
        std::fs::write(dir.join("app.json"), vec![b' '; MAX_MANIFEST as usize + 1]).unwrap();
        assert_eq!(read(&dir).unwrap_err(), "app.json is too large");
        // A list of them keeps only the good ones.
        app(&root, "good", base.clone());
        assert_eq!(find(&root).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["com.example.x"]);
    }

    #[test]
    fn one_app_answers_alone_two_ask_for_a_choice_and_the_choice_is_kept() {
        let root = temp("choice");
        let (apps, config) = (root.join("apps"), root.join("config"));
        // Only the shell's own Setlist takes Performances: it answers, nothing is asked.
        let r = Registry::load(Some(&apps), Some(&config));
        assert_eq!(r.answerer(SEND_PERFORMANCE), Answerer::One(Offer { app: SETLIST.into(), name: "Setlist".into(), built_in: true, signer_status: String::new() }));
        assert_eq!(r.answerer("com.example.open.pattern"), Answerer::None);
        assert!(r.contested().is_empty());
        // A second setlist app: the musician chooses.
        app(&apps, "gig", setlist_app("com.example.gig", "Gig Setlist"));
        let mut r = Registry::load(Some(&apps), Some(&config));
        let Answerer::Choose(offers) = r.answerer(SEND_PERFORMANCE) else { panic!("a choice") };
        assert_eq!(offers.iter().map(|o| o.app.as_str()).collect::<Vec<_>>(), [SETLIST, "com.example.gig"]);
        assert_eq!(r.contested(), [SEND_PERFORMANCE]);
        r.choose(SEND_PERFORMANCE, Some("com.example.gig")).unwrap();
        // Kept: read again (a restart), the second app answers without asking.
        let r = Registry::load(Some(&apps), Some(&config));
        assert_eq!(r.answerer(SEND_PERFORMANCE), Answerer::One(Offer { app: "com.example.gig".into(), name: "Gig Setlist".into(), built_in: false, signer_status: String::new() }));
        // The chosen app gone: asked again, not sent to nobody.
        std::fs::remove_dir_all(apps.join("gig")).unwrap();
        app(&apps, "other", setlist_app("com.example.other", "Other"));
        let mut r = Registry::load(Some(&apps), Some(&config));
        assert!(matches!(r.answerer(SEND_PERFORMANCE), Answerer::Choose(_)));
        // Ask each time again.
        r.choose(SEND_PERFORMANCE, None).unwrap();
        assert!(Registry::load(Some(&apps), Some(&config)).defaults.is_empty());
    }

    #[test]
    fn two_screens_choosing_keep_each_others_choices() {
        let root = temp("two-screens");
        let config = root.join("config");
        // The Library and Settings each read the choices, then each makes one.
        let (mut library, mut settings) = (Registry::load(None, Some(&config)), Registry::load(None, Some(&config)));
        library.choose(SEND_PERFORMANCE, Some("com.example.gig")).unwrap();
        settings.choose("com.example.open.pattern", Some("com.example.seq")).unwrap();
        let kept = Registry::load(None, Some(&config)).defaults;
        assert_eq!(kept.get(SEND_PERFORMANCE).map(String::as_str), Some("com.example.gig"), "{kept:?}");
        assert_eq!(kept.get("com.example.open.pattern").map(String::as_str), Some("com.example.seq"), "{kept:?}");
        assert_eq!(settings.defaults, kept, "the writer's copy is the file's");
    }

    #[test]
    fn an_app_without_a_build_here_offers_nothing_and_a_damaged_choices_file_is_none() {
        let root = temp("nobuild");
        let mut doc = setlist_app("com.example.elsewhere", "Elsewhere");
        doc["builds"] = json!({"no-such-platform": "bin/app"});
        app(&root.join("apps"), "elsewhere", doc);
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(root.join("config/apps.json"), "{\"defaults\": {\"x\": 5, \"a b\": \"c\"}").unwrap();
        let r = Registry::load(Some(&root.join("apps")), Some(&root.join("config")));
        assert_eq!(r.offers(SEND_PERFORMANCE).len(), 1, "only the shell's own");
        assert!(r.defaults.is_empty());
    }
}

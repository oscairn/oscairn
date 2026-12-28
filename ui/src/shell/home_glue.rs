// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for Home (issue #359): the installed apps read from the engine's package records and looked at again
//! once a second while Home shows, so a tile comes and goes with its package; the order and the view kept in `home.json` in
//! the configuration folder; an installed app opened through the apps' host, one that cannot be opened marked with why.

use super::*;
use crate::apps::{publisher_mark, Manifest, Registry, HOME, OPEN};
use crate::home::Mode;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::SystemTime;

/// The first token of Home's requests of the apps' host: the Library's count up from the bottom.
const TOKENS: u64 = 1 << 63;
/// The largest home.json read.
const MAX_FILE: u64 = 256 * 1024;

/// Where Home reads the apps and keeps its own file; none in a test that has not said where (`test_folders`).
#[derive(Clone, Default)]
pub struct Folders {
    pub apps: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub config: Option<PathBuf>,
}

#[cfg(test)]
thread_local! { static FOLDERS: RefCell<Folders> = RefCell::default(); }

/// Tests: this thread's shells read the apps and keep home.json there.
#[cfg(test)]
pub fn test_folders(folders: Folders) {
    FOLDERS.with(|f| *f.borrow_mut() = folders);
}

impl Folders {
    #[cfg(not(test))]
    fn found() -> Folders {
        Folders { apps: crate::apps::folder(), data: crate::settings::data_dir(), config: crate::settings::config_dir() }
    }
    #[cfg(test)]
    fn found() -> Folders {
        FOLDERS.with(|f| f.borrow().clone())
    }
}

/// What the shell knows of the installed apps for Home.
#[derive(Default)]
pub(super) struct Installed {
    on_device: bool,
    folders: Folders,
    /// The package records and the choices of the Apps page as last read (their time and size): None before the first look.
    read: Option<[Option<(SystemTime, u64)>; 2]>,
    look: slint::Timer,
    apps: Vec<Manifest>,
    /// Why an app did not start or stopped, by ID, until it opens or the packages change.
    failed: BTreeMap<String, String>,
    /// The apps asked to open, by the token of the answer.
    opening: HashMap<u64, String>,
    asked: u64,
}

impl Installed {
    /// A new token for a request of Home's.
    pub(super) fn token(&mut self) -> u64 {
        self.asked += 1;
        TOKENS + self.asked
    }

    /// The cards the apps describe in their manifests.
    pub(super) fn cards(&self) -> impl Iterator<Item = &crate::cards::Card> {
        self.apps.iter().flat_map(|m| &m.cards)
    }

    /// The app `id`, if its manifest offers `action`.
    pub(super) fn offering(&self, id: &str, action: &str) -> Option<Manifest> {
        self.apps.iter().find(|m| m.id == id && m.offers.iter().any(|o| o.0 == action)).cloned()
    }
}

impl App {
    /// Home as this shell starts: its order and view, and the apps installed.
    pub(super) fn start_home(&mut self, on_device: bool) {
        self.installed.on_device = on_device;
        self.installed.folders = Folders::found();
        let file = self.home_file().filter(|f| std::fs::metadata(f).is_ok_and(|m| m.len() <= MAX_FILE));
        if let Some(text) = file.and_then(|f| std::fs::read_to_string(f).ok()) {
            self.home.restore(&text);
            self.home.set_apps(vec![]);
        }
        self.look_at_apps();
        self.watch_apps();
        self.show_home();
        self.show_bar(); // Home's menu, before the engine has said anything
    }

    fn home_file(&self) -> Option<PathBuf> {
        self.installed.folders.config.as_ref().map(|c| c.join("home.json"))
    }

    /// The packages are looked at once a second while Home shows (a file's time and size; nothing is read or drawn unless
    /// they changed), and not at all behind another screen: Home shown again looks at once.
    pub(super) fn watch_apps(&mut self) {
        if self.id == 0 && self.screen == Screen::Home && self.installed.folders.data.is_some() {
            self.installed.look.start(slint::TimerMode::Repeated, Duration::from_secs(1), later(|a| {
                a.look_at_apps();
                a.ask_launcher(); // one that failed, after its time
            }));
        } else {
            self.installed.look.stop();
        }
    }

    /// The installed apps read again if the engine's package records or the choices among them changed; not under a tile being moved.
    pub(super) fn look_at_apps(&mut self) {
        let Folders { data, config, .. } = &self.installed.folders;
        let now = [data.as_ref().map(|d| d.join("packages.json")), config.as_ref().map(|c| c.join("apps.json"))]
            .map(|f| f.and_then(|f| std::fs::metadata(f).ok()).map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())));
        if self.id != 0 || self.installed.read == Some(now) || self.home.held().is_some() {
            return;
        }
        self.installed.read = Some(now);
        self.installed.failed.clear();
        let f = &self.installed.folders;
        let registry = Registry::load(f.apps.as_deref(), f.config.as_deref()).with_installed(f.data.as_deref());
        let launcher = launcher_glue::launcher_of(&registry);
        // A launcher has no tile: Home is it.
        let apps: Vec<Manifest> = registry.apps.into_iter().filter(|m| !m.offers.iter().any(|o| o.0 == HOME)).filter(|m| m.draws_on(self.surface())).collect();
        let mut tiles: Vec<home::App> = apps
            .iter()
            .map(|m| {
                let image = m.icon.as_deref().and_then(crate::apps::icon::load);
                let line = match publisher_mark(&m.signer_status) {
                    "" if m.version.is_empty() => String::new(),
                    "" => format!("Version {}", m.version),
                    mark => format!("Version {}, {mark}", m.version),
                };
                let fault = if m.executable.as_ref().is_some_and(|e| e.is_file()) { "" } else { "Its program for this computer is missing." };
                home::App { id: m.id.clone(), name: m.name.clone(), icon: if image.is_some() { -1 } else { home::NO_ICON }, image, line, fault: fault.into() }
            })
            .collect();
        tiles.extend(registry.faults.into_iter().map(|f| home::App { id: f.id, name: f.name, icon: home::NO_ICON, fault: f.why, ..Default::default() }));
        self.installed.apps = apps;
        if self.home.set_apps(tiles) {
            self.keep_home();
        }
        self.set_launcher(launcher);
        self.show_home();
    }

    /// The order and the view written to home.json.
    fn keep_home(&mut self) {
        let Some(file) = self.home_file() else { return };
        let text = serde_json::to_string_pretty(&self.home.kept()).unwrap_or_default() + "\n";
        if let Err(e) = crate::settings_look::write_atomic(&file, &text) {
            eprintln!("oscairn-ui: {}: {e}", file.display());
            self.say("Home's order and view could not be kept");
        }
    }

    /// Home after something was done to it: kept if the person changed its order or view, and shown.
    pub(super) fn home_done(&mut self) {
        if self.home.take_unsaved() {
            self.keep_home();
        }
        self.show_home();
        // Arranging began or ended: the bar's Back and title follow.
        if self.ui().is_some_and(|ui| ui.global::<Bar>().get_back() != self.back_shown()) {
            self.show_bar();
        }
    }

    /// Why the app cannot be opened, or did not the last time; empty: nothing known.
    pub(super) fn home_fault<'a>(&'a self, app: &'a home::App) -> &'a str {
        if app.fault.is_empty() { self.installed.failed.get(&app.id).map_or("", String::as_str) } else { &app.fault }
    }

    /// What Home's own menu (the top bar's "More") offers: arranging, and the three ways to show the apps, the present marked.
    pub(super) fn home_menu(&self) -> Vec<topbar::Act> {
        let act = |i: usize, label: &str, on: bool| topbar::Act { what: topbar::Do::Tool(i), label: label.into(), enabled: true, on, menu_only: true };
        let modes = Mode::ALL.iter().enumerate().map(|(i, (mode, _, name))| act(i + 1, name, *mode == self.home.mode));
        std::iter::once(act(0, "Move apps", self.home.arranging)).chain(modes).collect()
    }

    pub(super) fn home_tool(&mut self, i: usize) {
        self.bar_at = None; // the dial is on the tiles at once
        match i.checked_sub(1).and_then(|m| Mode::ALL.get(m)) {
            Some((mode, ..)) => {
                self.home.set_mode(*mode);
                if let Some(ui) = self.ui() {
                    ui.global::<HomeState>().set_mode(self.home.shown_mode() as i32);
                    self.home.columns = ui.get_home_columns().max(1) as usize;
                }
                self.show_home(); // the view's height in the new rows, which keeping the cursor in it needs
                self.home.keep_in_view();
            }
            None => self.home.arrange(!self.home.arranging),
        }
        self.home_done();
    }

    /// Where an app draws on this product, as its manifest names it.
    pub(super) fn surface(&self) -> &'static str {
        if self.installed.on_device { "panel" } else { "desktop" }
    }

    /// Whether no other program can be shown: on a device they draw only through its compositor.
    pub(super) fn no_screen(&self) -> bool {
        #[cfg(unix)]
        let composed = self.compositor.running();
        #[cfg(not(unix))]
        let composed = false;
        self.installed.on_device && !composed
    }

    /// Whether this app is an installed one with nowhere to be shown.
    pub(super) fn unshown(&self, app: &home::App) -> bool {
        self.no_screen() && self.installed.apps.iter().any(|m| m.id == app.id)
    }

    /// An installed app's tile chosen: its program started, or its window asked forward if it runs.
    pub(super) fn open_installed(&mut self, app: home::App) {
        if !app.fault.is_empty() {
            return self.open_notice(Screen::Home, &format!("{} cannot be opened", app.name), &app.fault, &["OK"]);
        }
        if self.unshown(&app) {
            return self.open_notice(Screen::Home, &app.name, "This app opens on a computer. It cannot be shown on this instrument yet.", &["OK"]);
        }
        if self.installed.opening.values().any(|id| *id == app.id) {
            return; // being opened
        }
        let Some(manifest) = self.installed.apps.iter().find(|m| m.id == app.id).cloned() else { return };
        let token = self.installed.token();
        self.installed.opening.insert(token, app.id);
        self.say(&format!("Opening {}", app.name));
        self.ask_app(manifest, OPEN, "", token);
    }

    /// The host's answer to one of Home's requests; false when the token is not Home's.
    pub(super) fn installed_opened(&mut self, token: u64, answer: &Result<String, String>) -> bool {
        if self.launcher_answered(token, answer) {
            return true;
        }
        let Some(id) = self.installed.opening.remove(&token) else { return token >= TOKENS };
        match answer {
            Ok(a) if a == crate::apps::CANCELED => {}
            Ok(_group) => {
                self.installed.failed.remove(&id);
                // Under a compositor no app brings its own window forward: the one it has, if any, is shown.
                #[cfg(unix)]
                if let Some(window) = _group.parse().ok().and_then(|g| self.compositor.window_of(g)) {
                    self.compositor.show(window);
                }
                self.front = None; // the shell's app shown next is in front again
                self.send(Request::Front, "apps.front", json!({ "app": id }));
            }
            Err(why) => {
                let name = self.installed.apps.iter().find(|m| m.id == id).map_or(id.clone(), |m| m.name.clone());
                self.installed.failed.insert(id, why.clone());
                // Over Home only: on another screen the bar says it, and the tile has it.
                let title = format!("{name} did not open");
                if self.screen == Screen::Home && self.question.is_none() && self.menu.is_none() {
                    self.open_notice(Screen::Home, &title, why, &["OK"]);
                } else {
                    self.say(&title);
                }
            }
        }
        self.show_home();
        true
    }

    /// An app the host supervises ended as it should not have: said in the bar, its tile marked until it opens again.
    pub(super) fn app_stopped(&mut self, params: &Value) {
        let text = params["text"].as_str().unwrap_or_default();
        self.say(text);
        self.own_stopped(params["app"].as_str().unwrap_or_default());
        if let Some(app) = params["app"].as_str().filter(|a| self.installed.apps.iter().any(|m| m.id == *a)) {
            self.installed.failed.insert(app.into(), text.into());
            self.show_home();
        }
    }
}

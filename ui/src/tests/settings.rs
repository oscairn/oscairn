// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app (settings_app.rs, ui/SETTINGS-APP.md) against a fake engine that answers as the real handlers do
//! (settings_fake.rs): the frame and its tabs, Appearance, the Top bar, MIDI controllers and Audio, each by the cursor
//! and by touch, and what each asks the engine.

use super::library::{footer, info, labels, rows, value_of};
use super::settings_fake::{dev, port, Settings as Fake};
use super::*;
use crate::menu;
use crate::profile::Profile;
use crate::settings_app::{Call, Id, Outcome, Screen as Settings};
use crate::{PartState, SettingsState};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// A sentence on the panel's lines.
pub fn wrapped(text: &str) -> Vec<String> {
    crate::library::wrap(text, crate::library::INFO_WIDTH)
}

pub fn tabs(ui: &Shell) -> Vec<String> {
    ui.global::<SettingsState>().get_pages().iter().map(|p| p.to_string()).collect()
}

/// A folder of the test's own, empty.
pub fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oscairn-ui-settings-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub struct Rig {
    pub s: super::Screen,
    pub c: Settings,
    pub e: Fake,
    pub config: PathBuf,
    /// What was asked later than at once, with the delay.
    pub delayed: Vec<(String, Duration)>,
    waiting: Vec<crate::settings_app::Send>,
    /// The menu the screen has open, the question and the keyboard's prompt.
    pub menu: Option<(String, Vec<menu::Item>)>,
    pub notice: Option<(String, String, Vec<String>)>,
    /// The open question's warning, said apart (empty: none).
    pub warning: String,
    pub prompt: Option<(String, String)>,
}

impl Rig {
    /// The Settings app on a profile (a built-in's id; none: a computer's) against `e`.
    pub fn new(name: &str, profile: Option<&str>, e: Fake) -> Rig {
        let s = super::Screen::new();
        tall(&s.ui);
        let profile = Profile::load(profile).unwrap();
        let mut c = Settings::new(&s.ui, &profile);
        let config = folder(name);
        c.set_folders(Some(config.clone()), crate::theme::Places { built_in: None, installed: Some(config.join("themes")) });
        c.open();
        c.shown();
        let mut r = Rig { s, c, e, config, delayed: vec![], waiting: vec![], menu: None, notice: None, warning: String::new(), prompt: None };
        r.settle();
        r
    }

    pub fn desktop(name: &str) -> Rig {
        Rig::new(name, None, Fake::new())
    }

    fn take(&mut self) {
        // What the shell does from its event loop: the theme chosen and the meters, shown.
        let (theme, meters, _popup, placement) = self.c.take_look();
        if let Some(theme) = theme {
            crate::theme::apply(&self.s.ui, &theme);
        }
        if let Some(p) = placement {
            self.s.ui.global::<crate::Theme>().set_tab_placement_setting(p);
        }
        if let Some(meters) = meters {
            crate::shell::show_settings(&self.s.ui, meters);
        }
        for work in self.c.take_work() {
            let done = work();
            self.c.worked(done);
        }
        if let Some(m) = self.c.take_menu() {
            self.menu = Some(m);
        }
        if let Some(n) = self.c.take_notice() {
            self.notice = Some(n);
            self.warning = self.c.take_notice_warning();
        }
        if let Some(p) = self.c.take_prompt() {
            self.prompt = Some(p);
        }
    }

    fn answer(&mut self, send: crate::settings_app::Send) {
        let Call { step, method, params } = send.call;
        let result = self.e.handle(method, &params);
        self.c.reply(Call { step, method, params }, result);
    }

    /// Answers what the screen asked, and what that made it ask, until it asks no more (a request to be asked later is
    /// noted, not asked).
    pub fn settle(&mut self) {
        self.take();
        for _ in 0..80 {
            let outs = std::mem::take(&mut self.c.out);
            if outs.is_empty() {
                return;
            }
            for send in outs {
                if let Some(after) = send.after {
                    self.delayed.push((send.call.method.to_string(), after));
                    self.waiting.push(send);
                    continue;
                }
                self.answer(send);
            }
            self.take();
        }
        panic!("the screen never stopped asking");
    }

    /// Answers what was asked later, once.
    pub fn later(&mut self) {
        for send in std::mem::take(&mut self.waiting) {
            self.answer(send);
        }
        self.settle();
    }

    /// Answers what was asked later, and what that makes it ask, until nothing is waiting.
    pub fn later_all(&mut self) {
        for _ in 0..80 {
            if self.waiting.is_empty() {
                return;
            }
            self.later();
        }
        panic!("the screen kept asking later");
    }

    /// The status the engine pushes, handed to the page shown.
    pub fn status(&mut self) {
        let status = self.e.status();
        self.c.status(&status);
        self.settle();
    }

    pub fn ui(&self) -> &Shell {
        &self.s.ui
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        let o = self.c.act(action);
        self.settle();
        o
    }

    /// The cursor onto row `label` (the first move shows it on the first row), and a press.
    pub fn press_row(&mut self, label: &str) -> Outcome {
        let target = labels(self.ui()).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(self.ui())));
        let now = match rows(self.ui()).iter().position(|x| x.cursor) {
            Some(at) => at as i32,
            None => {
                self.act(Action::Move { pane: None, by: 1 });
                0
            }
        };
        if target as i32 != now {
            self.act(Action::Move { pane: None, by: target as i32 - now });
        }
        self.act(Action::Confirm(None))
    }

    /// The cursor onto row `index` and a press, for rows whose labels repeat.
    pub fn press_index(&mut self, index: usize) -> Outcome {
        let now = match rows(self.ui()).iter().position(|x| x.cursor) {
            Some(at) => at as i32,
            None => {
                self.act(Action::Move { pane: None, by: 1 });
                0
            }
        };
        if index as i32 != now {
            self.act(Action::Move { pane: None, by: index as i32 - now });
        }
        self.act(Action::Confirm(None))
    }

    /// A page shown by its tab.
    pub fn page(&mut self, id: Id) {
        let at = self.c.pages().iter().position(|p| *p == id).unwrap_or_else(|| panic!("{id:?} in {:?}", self.c.pages()));
        self.c.show_page(at);
        self.settle();
    }

    /// The menu open: its title and labels.
    pub fn menu_labels(&self) -> (String, Vec<String>) {
        let (title, items) = self.menu.as_ref().expect("a menu is open");
        (title.clone(), items.iter().map(|i| i.label.clone()).collect())
    }

    /// The menu's labels ticked.
    pub fn ticked(&self) -> Vec<String> {
        self.menu.as_ref().expect("a menu is open").1.iter().filter(|i| i.tick == Some(true)).map(|i| i.label.clone()).collect()
    }

    /// A choice of the menu open, by its label; the menu closes.
    pub fn choose(&mut self, label: &str) {
        let (_, items) = self.menu.take().expect("a menu is open");
        let item = items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label} in {:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>()));
        let menu::Kind::Choice(id) = item.kind else { panic!("{label} is not a choice") };
        self.c.chosen(id);
        self.settle();
    }

    /// The question's answer by its label.
    pub fn answer_notice(&mut self, label: &str) {
        let (_, _, choices) = self.notice.take().expect("a question is open");
        let at = choices.iter().position(|c| c == label).unwrap_or_else(|| panic!("{label} in {choices:?}"));
        self.c.noticed(Some(at));
        self.settle();
    }

    /// The keyboard's text for the prompt a press made.
    pub fn type_text(&mut self, text: &str) {
        self.c.entered(text);
        self.settle();
    }

    pub fn tool(&mut self, label: &str) -> Outcome {
        let at = self.c.bar_tools().iter().position(|t| t.label.starts_with(label)).unwrap_or_else(|| panic!("{label} in {:?}", self.c.bar_tools()));
        let o = self.c.tool(at);
        if let Outcome::Prompt(t, x) = &o {
            self.prompt = Some((t.clone(), x.clone()));
        }
        self.settle();
        o
    }

    /// What the footer says.
    pub fn said(&self) -> String {
        footer(self.ui()).0
    }

    pub fn danger_lines(&self) -> Vec<String> {
        self.ui().global::<PartState>().get_info().iter().filter(|l| l.failed).map(|l| l.text.to_string()).collect()
    }
}

// ---- S: the frame ----

// The pages the profile has, as tabs in the order Appearance, Top bar, MIDI controllers, Audio, Ableton Link, Package repositories,
// Signing keys, About; the keyboard's profile fixes its audio device, which its Audio page shows read-only beside the capture length (S2, S3, #19).
#[test]
fn the_pages_are_the_profiles_tabs() {
    let r = Rig::desktop("tabs-desktop");
    assert_eq!(tabs(r.ui()), ["Appearance", "Top bar", "MIDI controllers", "Audio", "Ableton Link", "Package repositories", "Packages", "Plugins", "Signing keys", "Backup", "Apps", "Start", "Diagnostics", "About"]);
    assert_eq!(r.c.path(), ["Settings", "Appearance"]);
    let r = Rig::new("tabs-fantom", Some("fantom-07"), Fake::null());
    assert_eq!(tabs(r.ui()), ["Appearance", "Top bar", "MIDI controllers", "Audio", "Ableton Link", "Package repositories", "Packages", "Plugins", "Signing keys", "Backup", "Apps", "Start", "Diagnostics", "Update", "About"], "Audio is there where the profile fixes the device");
    for id in ["ignite", "imx8mm-evk", "kick", "modx-m", "qemu-aarch64"] {
        let r = Rig::new(&format!("tabs-{id}"), Some(id), Fake::new());
        assert!(tabs(r.ui()).contains(&"Audio".to_string()), "{id} leaves the device to the engine: it has the page");
    }
}

// A tab shows its page, by touch and by the dial: the dial or the left knob walks the tabs from the first row, a press
// shows one, past the last it leaves for the list; the path in the bar follows (S2, S7).
#[test]
fn a_tab_shows_its_page_by_touch_and_by_the_dial() {
    let mut r = Rig::desktop("tabs-walk");
    r.c.tap_page(1);
    r.settle();
    assert_eq!(r.c.path(), ["Settings", "Top bar"]);
    assert_eq!(r.ui().global::<SettingsState>().get_page(), 1);
    assert_eq!(labels(r.ui()), ["CPU", "RAM", "Shortcut 1", "Shortcut 2", "Shortcut 3"]);
    // Up from the first row reaches the tabs, the dial walks them, a press shows one.
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Move { pane: None, by: -1 });
    assert_eq!(r.ui().global::<SettingsState>().get_page_cursor(), 1, "the cursor is on the tab of the page shown");
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Confirm(None));
    assert_eq!(r.c.path(), ["Settings", "MIDI controllers"]);
    // Past the last tab the dial goes back to the list.
    r.act(Action::End(1));
    r.act(Action::Move { pane: None, by: 1 });
    assert_eq!(r.ui().global::<SettingsState>().get_page_cursor(), -1);
    // Cancel with nothing to drop leaves the app.
    r.act(Action::Cancel(None));
    assert_eq!(r.act(Action::Cancel(None)), Outcome::Back);
}

// Each page reads when it is shown and not otherwise; nothing at rest asks, no timer is waiting (S5).
#[test]
fn a_page_asks_when_shown_and_nothing_at_rest() {
    let mut r = Rig::desktop("rest");
    assert!(r.e.calls.is_empty(), "Appearance reads files, not the engine: {:?}", r.e.methods());
    r.page(Id::Audio);
    assert_eq!(r.e.methods(), ["audio.devices", "audio.outputMode", "audio.outputMirrors", "capture.buffer", "settings.usbOutput"]);
    r.page(Id::Controllers);
    r.page(Id::Repositories);
    r.page(Id::Keys);
    r.page(Id::About);
    assert_eq!(r.e.methods(), ["audio.devices", "audio.outputMode", "audio.outputMirrors", "capture.buffer", "settings.usbOutput", "controllers.inputs", "transport.get", "settings.keepTempo", "packages.repositories", "keys.list", "packages.preinstalled", "system.reset"]);
    assert!(r.delayed.is_empty(), "nothing is asked again: {:?}", r.delayed);
    r.e.calls.clear();
    r.page(Id::Audio);
    // A status that says nothing changed asks nothing.
    r.status();
    r.status();
    assert_eq!(r.e.methods(), ["audio.devices", "audio.outputMode", "audio.outputMirrors", "capture.buffer", "settings.usbOutput"], "only the page's own opening");
}

// An engine that is busy with a long request refuses what is asked; the screen asks again in a moment, and answers the
// dial meanwhile (S4).
#[test]
fn a_busy_engine_is_asked_again() {
    let mut r = Rig::desktop("busy");
    r.e.busy = 3;
    r.page(Id::Controllers);
    assert_eq!(r.e.methods(), ["controllers.inputs", "transport.get", "settings.keepTempo"], "refused as busy");
    assert_eq!(r.delayed, [("controllers.inputs".to_string(), Duration::from_millis(300)), ("transport.get".to_string(), Duration::from_millis(300)), ("settings.keepTempo".to_string(), Duration::from_millis(300))]);
    r.act(Action::Move { pane: None, by: 1 }); // the screen is alive
    assert!(rows(r.ui()).iter().any(|x| x.cursor));
    r.later_all();
    assert_eq!(r.e.methods(), ["controllers.inputs", "transport.get", "settings.keepTempo", "controllers.inputs", "transport.get", "settings.keepTempo"], "refused twice, then answered");
    assert_eq!(labels(r.ui()), ["MIDI inputs", "Keep the tempo"]);
    assert_eq!(value_of(r.ui(), "MIDI inputs"), "No MIDI input is connected");
}

// ---- A: Appearance ----

fn font_of(id: &str, into: &std::path::Path) {
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hosts/common/themes/oscairn-dark");
    let _ = id;
    std::fs::create_dir_all(into.join("fonts")).unwrap();
    for f in ["theme.json", "fonts/Inter-Regular.ttf", "fonts/Inter-Bold.ttf", "fonts/OFL.txt"] {
        std::fs::copy(from.join(f), into.join(f)).unwrap();
    }
}

/// A theme of the player's own, installed under `config`/themes: a copy of the dark one under another id and name.
pub fn installed_theme(config: &std::path::Path, id: &str, name: &str, change: impl FnOnce(&mut Value)) {
    let into = config.join("themes").join(id);
    font_of(id, &into);
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(into.join("theme.json")).unwrap()).unwrap();
    doc["id"] = json!(id);
    doc["name"] = json!(name);
    change(&mut doc);
    std::fs::write(into.join("theme.json"), doc.to_string()).unwrap();
}

// The themes are listed by name, the built-in ones and the installed ones, the one in use marked; a folder not named
// after its id, one that does not parse and an installed one with a built-in's id are left out; the panel says what the
// theme under the cursor sets (A1, A3, A4).
#[test]
fn the_installed_themes_are_listed_with_what_each_sets() {
    let config = folder("themes-list");
    installed_theme(&config, "evening-glass", "Evening Glass", |d| {
        d["spacing"] = json!(1.3);
        d["fontScale"] = json!(1.2);
        d["style"]["tabPlacement"] = json!("side");
    });
    installed_theme(&config, "oscairn-dark", "A Fake Dark", |_| {});
    std::fs::create_dir_all(config.join("themes/broken")).unwrap();
    std::fs::write(config.join("themes/broken/theme.json"), "{").unwrap();
    installed_theme(&config, "misnamed", "Misnamed", |_| {});
    std::fs::rename(config.join("themes/misnamed"), config.join("themes/other-folder")).unwrap();
    let s = super::Screen::new();
    tall(&s.ui);
    let mut c = Settings::new(&s.ui, &Profile::load(None).unwrap());
    c.set_folders(Some(config.clone()), crate::theme::Places { built_in: None, installed: Some(config.join("themes")) });
    c.open();
    c.shown();
    let names = labels(&s.ui);
    assert_eq!(names, ["Oscairn Block", "Oscairn Classic", "Oscairn Dark", "Oscairn Light", "Evening Glass", "Tab placement"], "{names:?}");
    let marked: Vec<(String, String)> = rows(&s.ui).into_iter().map(|r| (r.label.to_string(), r.value.to_string())).filter(|r| !r.1.is_empty()).collect();
    assert_eq!(marked[..1], [("Oscairn Dark".to_string(), "In use".to_string())], "none chosen: the built-in default is in use");
    assert_eq!(marked[1..], [("Tab placement".to_string(), "Automatic ›".to_string())], "and the Tab placement row after the themes");
    c.act(Action::Move { pane: None, by: 1 });
    c.act(Action::Move { pane: None, by: 4 });
    let said = info(&s.ui);
    assert!(said.contains(&"Evening Glass".to_string()) && said.iter().any(|l| l.contains("Spacing 1.30, font scale 1.20")) && said.iter().any(|l| l.contains("placed side")), "{said:?}");
}

// A theme is chosen with a press: it is shown at once on every screen and kept in appearance.txt, the file the JUCE
// app reads, replaced whole; the choice is the one in use afterwards (A2, A4, A7).
#[test]
fn choosing_a_theme_shows_it_and_keeps_it() {
    let mut r = Rig::desktop("themes-pick");
    installed_theme(&r.config, "evening-glass", "Evening Glass", |d| d["radius"] = json!(14));
    r.c.open();
    r.settle();
    assert_eq!(r.ui().global::<crate::Theme>().get_id().as_str(), "");
    r.press_row("Evening Glass");
    assert_eq!(std::fs::read_to_string(r.config.join("appearance.txt")).unwrap(), "evening-glass");
    assert_eq!(r.ui().global::<crate::Theme>().get_id().as_str(), "evening-glass", "shown at once");
    assert_eq!(r.ui().global::<crate::Theme>().get_radius(), 14.);
    assert_eq!(value_of(r.ui(), "Evening Glass"), "In use");
    assert_eq!(value_of(r.ui(), "Oscairn Dark"), "");
    assert_eq!(r.said(), "Evening Glass is shown.");
    // Another program chose a theme: the page marks it when the shell has shown it.
    std::fs::write(r.config.join("appearance.txt"), "oscairn-light").unwrap();
    r.c.open();
    assert_eq!(value_of(r.ui(), "Oscairn Light"), "In use");
    assert!(!r.config.join("appearance.txt.tmp").exists(), "written through a temporary file that is gone");
    assert!(r.e.calls.is_empty(), "the theme is not the engine's");
}

// The Appearance page's Tab placement (RFC 0051, #622), its last row: Automatic by default; a press opens Automatic, Top,
// Side and Bottom, the one in use ticked; a choice is kept in tab-placement.txt at once and shown at once (the screens'
// Theme.tab-placement-setting); the page shown again reads what is kept. Reached by the dial (press_row) and by touch.
#[test]
fn the_tab_placement_is_chosen_and_kept() {
    let mut r = Rig::desktop("tab-placement");
    let setting = |r: &Rig| r.ui().global::<crate::Theme>().get_tab_placement_setting();
    assert_eq!(labels(r.ui()).last().map(String::as_str), Some("Tab placement"), "after the themes");
    assert_eq!(value_of(r.ui(), "Tab placement"), "Automatic ›", "Automatic the default");
    r.press_row("Tab placement");
    assert_eq!(r.menu_labels(), ("Tab placement".to_string(), ["Automatic", "Top", "Side", "Bottom"].map(String::from).to_vec()));
    assert_eq!(r.ticked(), ["Automatic"]);
    r.choose("Bottom");
    assert_eq!(std::fs::read_to_string(r.config.join("tab-placement.txt")).unwrap(), "bottom\n");
    assert_eq!((value_of(r.ui(), "Tab placement").as_str(), setting(&r)), ("Bottom ›", crate::TabPlacement::Bottom), "kept and shown at once");
    // By touch: a tap on the row.
    let at = labels(r.ui()).iter().position(|l| l == "Tab placement").unwrap();
    r.c.tap(at as i32);
    r.settle();
    assert_eq!(r.ticked(), ["Bottom"]);
    r.choose("Top");
    assert_eq!((std::fs::read_to_string(r.config.join("tab-placement.txt")).unwrap().as_str(), setting(&r)), ("top\n", crate::TabPlacement::Top));
    r.page(Id::Start);
    r.page(Id::Appearance);
    assert_eq!(value_of(r.ui(), "Tab placement"), "Top ›", "read again from what is kept");
    assert_eq!(crate::settings::parse_tab_placement("sideways"), crate::TabPlacement::Auto, "an unknown word reads as Automatic");
}

// Another program chose a theme (the JUCE app, another window) and the shell showed it: the page marks it, at the time the
// shell tells it, with nothing read again (A7).
#[test]
fn a_theme_chosen_elsewhere_is_marked_when_the_shell_shows_it() {
    let mut r = Rig::desktop("themes-follow");
    assert_eq!(value_of(r.ui(), "Oscairn Dark"), "In use");
    let places = crate::theme::Places::default();
    crate::theme::apply(r.ui(), &crate::theme::chosen(&places, "oscairn-light", ""));
    assert_eq!(value_of(r.ui(), "Oscairn Dark"), "In use", "not before it is told");
    r.c.theme_shown();
    assert_eq!((value_of(r.ui(), "Oscairn Light"), value_of(r.ui(), "Oscairn Dark")), ("In use".to_string(), "".to_string()));
}

// A theme that cannot be used is refused with the reason and nothing is written; a choice the program cannot keep is
// said; a chosen theme that fails to load shows the default and the page says why (A2, A5).
#[test]
fn a_theme_that_cannot_be_used_is_said() {
    let mut r = Rig::desktop("themes-refused");
    installed_theme(&r.config, "no-license", "No License", |_| {});
    std::fs::remove_file(r.config.join("themes/no-license/fonts/OFL.txt")).unwrap();
    r.c.open();
    r.settle();
    r.press_row("No License");
    assert_eq!(r.danger_lines(), ["Theme file is missing"]);
    assert!(!r.config.join("appearance.txt").exists(), "nothing is written for a theme that cannot be read");
    assert_eq!(value_of(r.ui(), "Oscairn Dark"), "In use");
    // Chosen elsewhere and broken since: the default is shown, and the page says why.
    std::fs::write(r.config.join("appearance.txt"), "no-license").unwrap();
    r.c.open();
    r.settle();
    assert_eq!(value_of(r.ui(), "Oscairn Dark"), "In use");
    assert!(r.danger_lines().iter().any(|l| l.contains("Theme file is missing")), "{:?}", r.danger_lines());
    // The configuration folder cannot be written.
    let blocked = folder("themes-blocked").join("file");
    std::fs::write(&blocked, "x").unwrap();
    r.c.set_folders(Some(blocked.join("under-a-file")), crate::theme::Places::default());
    r.c.open();
    r.settle();
    r.press_row("Oscairn Light");
    assert_eq!(r.danger_lines(), ["Cannot save appearance file"]);
}

// ---- T: the Top bar ----

// CPU and RAM each offer Bar and percent (the default), Bar, Percent and Hidden, the one kept ticked; a choice
// is stored in top-bar.json as the JUCE page stores it, at once, and the bar shows it at once (T1, T2, T4).
#[test]
fn the_top_bar_choices_are_stored_and_shown() {
    let mut r = Rig::desktop("topbar");
    r.page(Id::TopBar);
    assert_eq!(labels(r.ui()), ["CPU", "RAM", "Shortcut 1", "Shortcut 2", "Shortcut 3"]);
    assert_eq!(value_of(r.ui(), "CPU"), "Bar and percent ›");
    r.press_row("CPU");
    assert_eq!(r.menu_labels(), ("CPU".to_string(), ["Bar and percent", "Bar", "Percent", "Hidden"].map(String::from).to_vec()));
    assert_eq!(r.ticked(), ["Bar and percent"]);
    r.choose("Percent");
    assert_eq!(std::fs::read_to_string(r.config.join("top-bar.json")).unwrap(), "{\"cpu\":\"percent\"}\n");
    let bar = r.ui().global::<Bar>();
    assert!(!bar.get_cpu_bar() && bar.get_cpu_percent(), "the bar shows percent now");
    assert!(bar.get_ram_bar() && bar.get_ram_percent(), "RAM unchosen: both");
    r.press_row("RAM");
    r.choose("Hidden");
    assert_eq!(std::fs::read_to_string(r.config.join("top-bar.json")).unwrap(), "{\"cpu\":\"percent\",\"ram\":\"none\"}\n");
    assert!(!r.ui().global::<Bar>().get_ram_bar() && !r.ui().global::<Bar>().get_ram_percent());
    // Back to Bar and percent leaves the key out, as the JUCE page does.
    r.press_row("RAM");
    r.choose("Bar and percent");
    assert_eq!(std::fs::read_to_string(r.config.join("top-bar.json")).unwrap(), "{\"cpu\":\"percent\"}\n");
    // The page shown again reads what is kept.
    r.page(Id::Appearance);
    r.page(Id::TopBar);
    assert_eq!((value_of(r.ui(), "CPU"), value_of(r.ui(), "RAM")), ("Percent ›".to_string(), "Bar and percent ›".to_string()));
    assert!(r.e.calls.is_empty());
}

// The bar's shortcuts (#942): Performance and Library at first and one row more to add one, each a choice of the shell's own
// apps. An app chosen again moves to its new place, None takes one out, and the file keeps the list only when it is not the
// default; the page shown again reads it back.
#[test]
fn the_top_bar_shortcuts_are_chosen_in_order_and_stored() {
    let mut r = Rig::desktop("topbar-shortcuts");
    r.page(Id::TopBar);
    let file = |r: &Rig| std::fs::read_to_string(r.config.join("top-bar.json")).unwrap();
    assert_eq!(labels(r.ui()), ["CPU", "RAM", "Shortcut 1", "Shortcut 2", "Shortcut 3"]);
    assert_eq!((value_of(r.ui(), "Shortcut 1"), value_of(r.ui(), "Shortcut 2"), value_of(r.ui(), "Shortcut 3")), ("Performance ›".into(), "Library ›".into(), "None ›".into()));
    r.press_row("Shortcut 3");
    assert_eq!(r.menu_labels(), ("Shortcut 3".to_string(), ["None", "Performance", "Library", "Setlist", "Recordings", "Settings"].map(String::from).to_vec()));
    assert_eq!(r.ticked(), ["None"]);
    r.choose("Setlist");
    assert_eq!(file(&r), "{\"shortcuts\":[\"oscairn.performance\",\"oscairn.library\",\"oscairn.setlist\"]}\n");
    r.press_row("Shortcut 1");
    r.choose("Setlist");
    assert_eq!(file(&r), "{\"shortcuts\":[\"oscairn.setlist\",\"oscairn.library\"]}\n", "chosen again, it moves");
    r.press_row("Shortcut 2");
    r.choose("None");
    assert_eq!(file(&r), "{\"shortcuts\":[\"oscairn.setlist\"]}\n");
    assert_eq!(labels(r.ui()), ["CPU", "RAM", "Shortcut 1", "Shortcut 2"]);
    r.page(Id::Appearance);
    r.page(Id::TopBar);
    assert_eq!((value_of(r.ui(), "Shortcut 1"), value_of(r.ui(), "Shortcut 2")), ("Setlist ›".into(), "None ›".into()));
    r.press_row("Shortcut 1");
    r.choose("None");
    assert_eq!(file(&r), "{\"shortcuts\":[]}\n", "none at all is kept");
    r.press_row("Shortcut 1");
    r.choose("Performance");
    r.press_row("Shortcut 2");
    r.choose("Library");
    assert_eq!(file(&r), "{}\n", "the default again leaves the key out");
    assert!(r.e.calls.is_empty());
}

// A file an earlier version wrote, with "device" or no value, reads as Bar and percent and still loads.
#[test]
fn an_old_device_value_reads_as_bar_and_percent() {
    let mut r = Rig::desktop("topbar-old");
    std::fs::write(r.config.join("top-bar.json"), "{\"cpu\":\"device\",\"ram\":\"bar\"}\n").unwrap();
    r.page(Id::TopBar);
    assert_eq!((value_of(r.ui(), "CPU"), value_of(r.ui(), "RAM")), ("Bar and percent ›".to_string(), "Bar ›".to_string()));
    r.press_row("CPU");
    assert_eq!(r.ticked(), ["Bar and percent"]);
}

// The explanations are the reference's; a file that cannot be written is said in the danger color (T3).
#[test]
fn the_top_bar_says_why_it_was_not_saved() {
    let mut r = Rig::desktop("topbar-fail");
    r.page(Id::TopBar);
    assert!(info(r.ui()).iter().any(|l| l.starts_with("How full the CPU is")), "{:?}", info(r.ui()));
    let file = folder("topbar-blocked").join("file");
    std::fs::write(&file, "x").unwrap();
    r.c.set_folders(Some(file.join("under")), crate::theme::Places::default());
    r.press_row("CPU");
    r.choose("Bar");
    let danger = r.danger_lines();
    assert!(danger.join(" ").starts_with("Not saved: ") && danger.join(" ").contains("cannot be written"), "{danger:?}");
}

// ---- St: the Start page ----

// Opens to is a choice of Home (the default), Setlist, Performance and Library, the one kept ticked; a choice is
// stored in start.txt at once, whole by write_atomic, which the shell reads at its start.
#[test]
fn choosing_a_start_page_keeps_it() {
    let mut r = Rig::desktop("start");
    // Reached by the dial (the pages are a tab, never touch-only): the first move puts the cursor on the first row,
    // up out of it reaches the tabs, along to the Start tab, a press shows it, and past the last tab the dial leaves
    // the rail for the list, on the first row.
    let start_at = r.c.pages().iter().position(|p| *p == Id::Start).unwrap();
    let last = r.c.pages().len() - 1;
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Move { pane: None, by: -1 });
    r.act(Action::Move { pane: None, by: start_at as i32 });
    r.act(Action::Confirm(None));
    assert_eq!(r.c.path(), ["Settings", "Start"]);
    r.act(Action::Move { pane: None, by: (last - start_at + 1) as i32 });
    assert_eq!(labels(r.ui()), ["Opens to", "Control popup", "On-screen keyboard"]);
    assert_eq!(value_of(r.ui(), "Opens to"), "Home ›", "Home the default");
    r.press_row("Opens to");
    assert_eq!(r.menu_labels(), ("Start".to_string(), ["Home", "Setlist", "Performance", "Library"].map(String::from).to_vec()));
    assert_eq!(r.ticked(), ["Home"]);
    r.choose("Setlist");
    assert_eq!(std::fs::read_to_string(r.config.join("start.txt")).unwrap(), "setlist\n");
    assert_eq!(value_of(r.ui(), "Opens to"), "Setlist ›");
    r.press_row("Opens to");
    r.choose("Library");
    assert_eq!(std::fs::read_to_string(r.config.join("start.txt")).unwrap(), "library\n");
    assert_eq!(value_of(r.ui(), "Opens to"), "Library ›");
    // The page shown again reads what is kept.
    r.page(Id::Appearance);
    r.page(Id::Start);
    assert_eq!(value_of(r.ui(), "Opens to"), "Library ›");
}

// The Start page's "Control popup" switch (issue #513): on by default, a press turns it off and keeps the
// choice in control-popup.txt at once, whole by write_atomic, which the shell reads at its start; the page
// shown again reads what is kept.
#[test]
fn the_control_popup_switch_is_kept() {
    let mut r = Rig::desktop("popup-switch");
    r.page(Id::Start);
    assert_eq!(value_of(r.ui(), "Control popup"), "On", "on by default");
    r.press_row("Control popup");
    assert_eq!(value_of(r.ui(), "Control popup"), "Off");
    assert_eq!(std::fs::read_to_string(r.config.join("control-popup.txt")).unwrap(), "off\n");
    r.page(Id::Appearance);
    r.page(Id::Start);
    assert_eq!(value_of(r.ui(), "Control popup"), "Off", "the page shown again reads what is kept");
    r.press_row("Control popup");
    assert_eq!(value_of(r.ui(), "Control popup"), "On");
    assert_eq!(std::fs::read_to_string(r.config.join("control-popup.txt")).unwrap(), "on\n");
}

// ---- C: MIDI controllers ----

fn controllers() -> Fake {
    let mut e = Fake::new();
    e.ports = vec![port("Pad Controller", &[("pads-a", "Pad Box"), ("pads-b", "Pad Box Mk 2")]), port("Wooden Keys", &[]), {
        let mut p = port("Mixer Surface", &[("mixer", "Mixer Surface")]);
        p.kind = "mackie".into();
        p
    }];
    e
}

// Each MIDI input is a row with its profile and an Ignore switch under it; what each is said on the panel in the
// reference's words (C1, C2, C4).
#[test]
fn each_port_has_its_profile_and_an_ignore_switch() {
    let mut r = Rig::new("ctl", None, controllers());
    r.page(Id::Controllers);
    assert_eq!(labels(r.ui()), ["Pad Controller", "Ignore this port", "Wooden Keys", "Ignore this port", "Mixer Surface", "Ignore this port", "Keep the tempo"]);
    assert_eq!(value_of(r.ui(), "Pad Controller"), "Automatic (Pad Box) ›");
    assert_eq!(value_of(r.ui(), "Wooden Keys"), "Automatic ›");
    assert_eq!(rows(r.ui())[3].value, "Off");
    r.act(Action::Move { pane: None, by: 1 });
    assert_eq!(info(r.ui()), [vec!["Pad Controller".to_string()], wrapped("Played by Pad Box: its controls join.")].concat());
    r.act(Action::Move { pane: None, by: 2 });
    assert_eq!(info(r.ui()), [vec!["Wooden Keys".to_string()], wrapped("No controller profile fits it: it plays notes as any MIDI input does.")].concat());
    r.act(Action::Move { pane: None, by: 2 });
    assert_eq!(info(r.ui()), [vec!["Mixer Surface".to_string()], wrapped("Read as Mackie Control by Mixer Surface.")].concat());
    assert_eq!(r.e.methods(), ["controllers.inputs", "transport.get", "settings.keepTempo"]);
}

// A profile is chosen from Automatic, None, each that fits and Each of these where several do; each is one request, kept
// by the engine and shown as it answers (C2).
#[test]
fn a_ports_profile_is_chosen_from_a_list() {
    let mut r = Rig::new("ctl-choose", None, controllers());
    r.page(Id::Controllers);
    r.e.calls.clear();
    r.press_row("Pad Controller");
    assert_eq!(r.menu_labels(), ("Profile for Pad Controller".to_string(), ["Automatic (Pad Box)", "None", "Pad Box", "Pad Box Mk 2", "Each of these, by MIDI channel"].map(String::from).to_vec()));
    assert_eq!(r.ticked(), ["Automatic (Pad Box)"]);
    r.choose("Pad Box Mk 2");
    assert_eq!(r.e.called("controllers.choose"), [json!({"input": "Pad Controller", "profiles": ["pads-b"]})]);
    assert_eq!(value_of(r.ui(), "Pad Controller"), "Pad Box Mk 2 ›");
    r.press_row("Pad Controller");
    assert_eq!(r.ticked(), ["Pad Box Mk 2"]);
    r.choose("Each of these, by MIDI channel");
    assert_eq!(r.e.called("controllers.choose").last().unwrap(), &json!({"input": "Pad Controller", "profiles": ["pads-a", "pads-b"]}));
    assert_eq!(value_of(r.ui(), "Pad Controller"), "Each of these, by MIDI channel ›");
    assert_eq!(info(r.ui()).join(" "), "Pad Controller Played by Pad Box and the others chosen, by MIDI channel: its controls join.");
    r.press_row("Pad Controller");
    r.choose("None");
    assert_eq!(r.e.called("controllers.choose").last().unwrap(), &json!({"input": "Pad Controller", "profiles": []}));
    assert_eq!(value_of(r.ui(), "Pad Controller"), "None ›");
    r.press_row("Pad Controller");
    r.choose("Automatic (Pad Box)");
    assert_eq!(r.e.called("controllers.choose").last().unwrap(), &json!({"input": "Pad Controller", "automatic": true}));
    assert_eq!(value_of(r.ui(), "Pad Controller"), "Automatic (Pad Box) ›");
}

// Ignore turns a port off at once; its profile row is faint and does nothing while it is ignored (C3).
#[test]
fn ignoring_a_port_leaves_out_what_it_sends() {
    let mut r = Rig::new("ctl-ignore", None, controllers());
    r.page(Id::Controllers);
    r.e.calls.clear();
    r.press_index(3);
    assert_eq!(r.e.called("controllers.ignore"), [json!({"input": "Wooden Keys", "ignored": true})]);
    assert_eq!(rows(r.ui())[3].value, "On");
    assert!(rows(r.ui())[2].off, "the profile row is faint");
    r.act(Action::Move { pane: None, by: -1 });
    assert_eq!(info(r.ui())[1..].join(" "), "Ignored: everything it sends is left out.");
    r.press_row("Wooden Keys");
    assert!(r.menu.is_none(), "no list for an ignored port");
    r.press_index(3);
    assert_eq!(r.e.called("controllers.ignore").last().unwrap(), &json!({"input": "Wooden Keys", "ignored": false}));
    assert_eq!(rows(r.ui())[3].value, "Off");
}

// A refusal is said under its port, in the danger color, and the ports are listed again as they are (C5, C7).
#[test]
fn a_refused_choice_is_said_under_its_port() {
    let mut r = Rig::new("ctl-refused", None, controllers());
    r.page(Id::Controllers);
    r.e.fail = vec![("controllers.choose".into(), "The profile cannot play this port".into())];
    r.press_row("Pad Controller");
    r.choose("None");
    assert_eq!(r.e.methods().last().unwrap(), "controllers.inputs", "listed again");
    r.act(Action::Move { pane: None, by: 1 });
    r.act(Action::Move { pane: None, by: -1 });
    assert_eq!(value_of(r.ui(), "Pad Controller"), "Automatic (Pad Box) ›", "as the engine has it");
    assert_eq!(r.danger_lines(), ["The profile cannot play this port"]);
    r.e.fail = vec![("controllers.inputs".into(), "no controller service".into())];
    r.page(Id::Appearance);
    r.page(Id::Controllers);
    assert!(r.danger_lines().contains(&"no controller service".to_string()), "{:?}", r.danger_lines());
    assert!(info(r.ui()).contains(&"The inputs could not be read".to_string()));
}

// The page lists again when the status says the ports changed, and not for a status that does not (C6).
#[test]
fn the_ports_are_listed_again_when_the_status_says_so() {
    let mut r = Rig::new("ctl-status", None, controllers());
    r.page(Id::Controllers);
    r.status(); // the first status of the page: what it has
    r.e.calls.clear();
    r.status();
    assert!(r.e.calls.is_empty());
    r.e.ports.push(port("New Surface", &[]));
    r.e.midi_list += 1;
    r.status();
    assert_eq!(r.e.methods(), ["controllers.inputs"]);
    assert!(labels(r.ui()).contains(&"New Surface".to_string()));
    r.status();
    assert_eq!(r.e.methods(), ["controllers.inputs"], "once");
    // One of the page's own changes makes the engine say the list changed: listed once more, as the reference does.
    r.press_index(7);
    let after = r.e.methods().len();
    r.status();
    assert_eq!(r.e.methods().len(), after + 1);
}

// Keep the tempo is the page's last row whatever is connected (#471): read as the page opens, turned by a press, shown as the
// engine answers, and a refusal said beside it.
#[test]
fn keep_the_tempo_is_turned_on_the_last_row() {
    for ports in [true, false] {
        let mut r = if ports { Rig::new("keep-tempo", None, controllers()) } else { Rig::desktop("keep-tempo-none") };
        r.e.keep_tempo = ports; // as it was left
        r.page(Id::Controllers);
        let on = |r: &Rig| value_of(r.ui(), "Keep the tempo");
        assert_eq!(on(&r), if ports { "On" } else { "Off" });
        assert_eq!(labels(r.ui()).last().unwrap(), "Keep the tempo");
        r.press_row("Keep the tempo");
        assert_eq!((r.e.keep_tempo, on(&r).as_str()), (!ports, if ports { "Off" } else { "On" }));
        r.e.fail = vec![("settings.keepTempo".into(), "the file cannot be written".into())];
        r.press_row("Keep the tempo");
        assert_eq!(on(&r), if ports { "Off" } else { "On" }, "refused: as it was");
        r.act(Action::Move { pane: None, by: 100 });
        assert_eq!(r.danger_lines(), ["the file cannot be written"]);
        r.e.fail.clear();
        r.press_row("Keep the tempo");
        assert!(r.danger_lines().is_empty());
        assert_eq!(r.e.keep_tempo, ports);
    }
}

// A Clock out switch per MIDI output, after the inputs: it shows the engine's clock outputs, and a press is one
// `transport.set` putting that output in (or out of) the clock's set (RFC 0012). The engine sends clock, Start and
// Stop together to every output it names.
#[test]
fn a_clock_out_switch_turns_an_output_in_the_clocks_set() {
    let mut e = Fake::new();
    e.ports = vec![port("Pad Controller", &[("pads-a", "Pad Box")])];
    e.midi_outputs = vec![
        json!({"source": 1, "name": "Volca Drum", "kind": "port", "port": 1}),
        json!({"source": 2, "name": "Controller", "kind": "port", "port": 2}),
    ];
    // The clock goes out the Volca Drum now (its own device rule, as a part's MIDI out picks it).
    e.clock_outputs = vec![json!({"kind": "port", "port": 1, "pattern": "", "match": "contains"})];
    let mut r = Rig::new("ctl-clock", None, e);
    r.page(Id::Controllers);
    r.status(); // the outputs come in a status, as the engine pushes them
    assert_eq!(labels(r.ui()), ["Pad Controller", "Ignore this port", "Clock out: Volca Drum", "Clock out: Controller", "Keep the tempo"]);
    assert_eq!(value_of(r.ui(), "Clock out: Volca Drum"), "On", "the engine's clock output");
    assert_eq!(value_of(r.ui(), "Clock out: Controller"), "Off");
    r.act(Action::Move { pane: None, by: 1 }); // the first move shows the list
    r.act(Action::Move { pane: None, by: 2 }); // onto the Volca Drum
    assert_eq!(info(r.ui()).join(" "), "Volca Drum Volca Drum sends the tempo, Start, Stop and Song Position when the transport plays.");
    // Turn the Controller on too: it joins the clock's outputs, both rules sent as one request.
    r.press_index(3);
    assert_eq!(r.e.called("transport.set").last().unwrap(), &json!({"clockOutputs": [
        {"kind": "port", "port": 1, "pattern": "", "match": "contains"},
        {"kind": "port", "port": 2, "pattern": "", "match": "contains"}
    ]}));
    assert_eq!(value_of(r.ui(), "Clock out: Controller"), "On");
    // Turn the Volca Drum off: it leaves the set.
    r.press_index(2);
    assert_eq!(r.e.called("transport.set").last().unwrap(), &json!({"clockOutputs": [{"kind": "port", "port": 2, "pattern": "", "match": "contains"}]}));
    assert_eq!(value_of(r.ui(), "Clock out: Volca Drum"), "Off");
}

// ---- D: Audio ----

// The devices are listed when the page opens: output, input where there are inputs, rate and buffer size of the open
// output ("128 samples (2.7 ms)"), and what the device is (D1, D6).
#[test]
fn the_audio_devices_are_listed() {
    let mut r = Rig::desktop("audio");
    r.page(Id::Audio);
    assert_eq!(r.e.methods(), ["audio.devices", "audio.outputMode", "audio.outputMirrors", "capture.buffer", "settings.usbOutput"]);
    assert_eq!(labels(r.ui()), ["Output", "Output mode", "Input", "Sample rate", "Buffer size", "Capture buffer"]);
    assert_eq!(value_of(r.ui(), "Output"), "Built-in Output ›");
    assert_eq!(value_of(r.ui(), "Output mode"), "Stereo ›");
    assert_eq!(value_of(r.ui(), "Input"), "Built-in Microphone ›");
    assert_eq!(value_of(r.ui(), "Sample rate"), "48000 Hz ›");
    assert_eq!(value_of(r.ui(), "Buffer size"), "128 samples (2.7 ms) ›");
    assert_eq!(value_of(r.ui(), "Capture buffer"), "30 s (11 MB) ›");
    assert_eq!(info(r.ui()), [vec!["Output".to_string()], wrapped("The system's default device.")].concat());
    r.e.audio.source = "user".into();
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(info(r.ui()), [vec!["Output".to_string()], wrapped("Chosen here; it opens again at the next start.")].concat());
    r.e.audio.source = "profile".into();
    r.e.audio.notice = "Studio Interface was not there: the default opened".into();
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(r.danger_lines(), wrapped("Studio Interface was not there: the default opened"), "a choice passed over is said first, in the danger color");
    assert!(info(r.ui()).join(" ").contains("Set when the engine started"));
    // No input row where the engine lists no inputs.
    r.e.audio.inputs.clear();
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(labels(r.ui()), ["Output", "Output mode", "Sample rate", "Buffer size", "Capture buffer"]);
}

// Output mode (#1013) is a row of Settings -> Audio: Stereo, Mono Sum (L+R), Left Only (L -> L+R),
// sent as `audio.outputMode {mode}` and kept in sync with `status.outputMode`.
#[test]
fn output_mode_is_chosen_and_tracks_status() {
    let mut r = Rig::desktop("output-mode");
    r.page(Id::Audio);
    assert_eq!(value_of(r.ui(), "Output mode"), "Stereo ›");
    r.e.calls.clear();
    r.press_row("Output mode");
    assert_eq!(r.menu_labels().1, ["Stereo", "Mono Sum (L+R)", "Left Only (L → L+R)"]);
    assert_eq!(r.ticked(), ["Stereo"]);
    r.choose("Mono Sum (L+R)");
    assert_eq!(r.e.called("audio.outputMode"), [json!({"mode": "mono-sum"})]);
    assert_eq!(value_of(r.ui(), "Output mode"), "Mono Sum (L+R) ›");
    r.press_row("Output mode");
    r.choose("Left Only (L → L+R)");
    assert_eq!(r.e.called("audio.outputMode").last().unwrap(), &json!({"mode": "left-only"}));
    assert_eq!(value_of(r.ui(), "Output mode"), "Left Only (L → L+R) ›");
    // Choosing the already-selected mode sends nothing.
    let n = r.e.called("audio.outputMode").len();
    r.press_row("Output mode");
    r.choose("Left Only (L → L+R)");
    assert_eq!(r.e.called("audio.outputMode").len(), n);
    // An external change arriving via status updates the row.
    r.e.output_mode = "stereo".into();
    r.status();
    assert_eq!(value_of(r.ui(), "Output mode"), "Stereo ›");
}

// The FANTOM's profile fixes its audio device: its Audio page shows the device read-only and still holds the capture length (#19).
#[test]
fn the_capture_buffer_is_reached_on_a_device_that_fixes_the_audio() {
    let mut e = Fake::null();
    e.audio.fixed = true;
    let mut r = Rig::new("capture-fantom", Some("fantom-07"), e);
    r.page(Id::Audio);
    assert!(rows(r.ui())[0].off, "the fixed output is faint");
    assert_eq!(value_of(r.ui(), "Capture buffer"), "30 s (11 MB) ›");
    r.e.calls.clear();
    r.press_row("Capture buffer");
    r.choose("60 s (22 MB)");
    assert_eq!(r.e.called("capture.buffer"), [json!({"seconds": 60.0}), json!({})]);
}

// The capture buffer (issue #19) is a row of the Audio page: it shows the engine's saved length, offers exactly the
// engine's choices (Only those up to the device's maximum), and a choice is one `capture.buffer {seconds}` whose saved
// length is read back.
#[test]
fn the_capture_buffer_is_chosen_from_the_engines_choices() {
    let mut r = Rig::desktop("capture-buffer");
    r.page(Id::Audio);
    assert_eq!(value_of(r.ui(), "Capture buffer"), "30 s (11 MB) ›", "the engine's saved length is what the row shows, with the memory it costs");
    r.e.calls.clear();
    r.press_row("Capture buffer");
    assert_eq!(r.menu_labels().1, ["Off", "10 s (4 MB)", "15 s (5 MB)", "30 s (11 MB)", "60 s (22 MB)", "120 s (44 MB)"], "every choice says what its rings cost in memory");
    assert_eq!(r.ticked(), ["30 s (11 MB)"]);
    r.choose("60 s (22 MB)");
    assert_eq!(r.e.called("capture.buffer"), [json!({"seconds": 60.0}), json!({})], "a length chosen is one `capture.buffer {{seconds}}`, read back");
    assert_eq!(value_of(r.ui(), "Capture buffer"), "60 s (22 MB) ›");
    // The one already open is no change.
    let n = r.e.called("capture.buffer").len();
    r.press_row("Capture buffer");
    r.choose("60 s (22 MB)");
    assert_eq!(r.e.called("capture.buffer").len(), n);
    // Only the engine's choices are offered: past the device's maximum none is.
    r.e.capture.choices = vec![0., 10., 15., 30., 60.];
    r.e.capture.max = 60.;
    r.page(Id::Appearance);
    r.page(Id::Audio);
    r.press_row("Capture buffer");
    assert_eq!(r.menu_labels().1, ["Off", "10 s (4 MB)", "15 s (5 MB)", "30 s (11 MB)", "60 s (22 MB)"]);
    assert!(!r.menu_labels().1.iter().any(|l| l == "120 s (44 MB)"), "above the device's maximum is not offered");
}

// A device that sends its sound to a computer over USB (#435) shows which pair of outputs goes, the main one by default; a
// pair chosen is one `settings.usbOutput {channel}`, read back. A device that sends none shows no row.
#[test]
fn the_pair_sent_to_a_computer_is_chosen_where_the_device_sends_one() {
    let mut r = Rig::desktop("usb-output");
    r.page(Id::Audio);
    assert!(!labels(r.ui()).contains(&"USB to computer".to_string()), "none sent, no row");
    r.e.usb_output = (0, 6, true);
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(value_of(r.ui(), "USB to computer"), "Outputs 1–2 (main) ›");
    r.e.calls.clear();
    r.press_row("USB to computer");
    assert_eq!(r.menu_labels().1, ["Outputs 1–2 (main)", "Outputs 3–4", "Outputs 5–6"]);
    assert_eq!(r.ticked(), ["Outputs 1–2 (main)"]);
    r.choose("Outputs 3–4");
    assert_eq!(r.e.called("settings.usbOutput"), [json!({"channel": 2}), json!({})], "one request, read back");
    assert_eq!(value_of(r.ui(), "USB to computer"), "Outputs 3–4 ›");
    r.e.usb_output = (0, 5, true);
    r.page(Id::Appearance);
    r.page(Id::Audio);
    r.press_row("USB to computer");
    assert_eq!(r.menu_labels().1, ["Outputs 1–2 (main)", "Outputs 3–4", "Output 5"], "a last output by itself");
    // A saved channel past a smaller device's outputs falls back to main, matching the audio callback.
    r.e.usb_output = (4, 2, true);
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(value_of(r.ui(), "USB to computer"), "Outputs 1–2 (main) ›");
    r.press_row("USB to computer");
    assert_eq!(r.ticked(), ["Outputs 1–2 (main)"]);
    // Zero channels hides the row rather than showing an empty menu.
    r.e.usb_output = (0, 0, true);
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert!(!labels(r.ui()).contains(&"USB to computer".to_string()));
}

// A choice is one `audio.set` of that choice alone: the output, the input, the rate (an integer) and the buffer size;
// the answer is what is shown, "Opening it..." while it is out (D2 to D5, D7).
#[test]
fn each_audio_choice_is_one_request() {
    let mut r = Rig::desktop("audio-set");
    r.page(Id::Audio);
    r.e.calls.clear();
    r.press_row("Buffer size");
    assert_eq!(r.menu_labels().1, ["64 samples (1.3 ms)", "128 samples (2.7 ms)", "256 samples (5.3 ms)", "512 samples (10.7 ms)"]);
    assert_eq!(r.ticked(), ["128 samples (2.7 ms)"]);
    r.choose("256 samples (5.3 ms)");
    assert_eq!(r.e.called("audio.set"), [json!({"bufferSize": 256})]);
    assert_eq!(value_of(r.ui(), "Buffer size"), "256 samples (5.3 ms) ›");
    r.press_row("Sample rate");
    assert_eq!(r.menu_labels().1, ["44100 Hz", "48000 Hz", "96000 Hz"]);
    r.choose("96000 Hz");
    assert_eq!(r.e.called("audio.set").last().unwrap(), &json!({"sampleRate": 96000}));
    r.press_row("Output");
    r.choose("Studio Interface");
    assert_eq!(r.e.called("audio.set").last().unwrap(), &json!({"output": "Studio Interface"}));
    assert_eq!(value_of(r.ui(), "Output"), "Studio Interface ›");
    // The rates and sizes are those of the output now open.
    r.press_row("Buffer size");
    assert_eq!(r.menu_labels().1, ["32 samples (0.7 ms)", "64 samples (1.3 ms)", "128 samples (2.7 ms)"].map(String::from).to_vec());
    r.menu = None;
    r.press_row("Input");
    r.choose("Studio Interface");
    assert_eq!(r.e.called("audio.set").last().unwrap(), &json!({"input": "Studio Interface"}));
    // The one already open is no change.
    let n = r.e.called("audio.set").len();
    r.press_row("Input");
    r.choose("Studio Interface");
    assert_eq!(r.e.called("audio.set").len(), n);
}

// ---- L: Ableton Link ----

// Off on every interface; each has a switch, start and stop have theirs, all by the dial and a press; who is there is read
// again a moment after a change, and by a press; anyone on the network can change the tempo, which the page says (RFC 0039).
#[test]
fn link_is_turned_on_per_interface() {
    let mut r = Rig::desktop("link");
    r.page(Id::Link);
    assert_eq!(r.e.called("link.get").len(), 1);
    assert_eq!(labels(r.ui()), ["This device's own apps", "en0", "stage wifi", "Share start and stop", "Others connected"]);
    assert_eq!(value_of(r.ui(), "en0"), "Off");
    assert_eq!(value_of(r.ui(), "Others connected"), "Link is off");
    assert!(info(r.ui()).join(" ").contains("anyone on that network can change the tempo"), "{:?}", info(r.ui()));
    r.press_row("en0");
    r.press_row("stage wifi");
    assert_eq!(r.e.called("link.set"), [json!({"interfaces": ["en0"]}), json!({"interfaces": ["en0", "stage wifi"]})]);
    assert!(info(r.ui()).join(" ").contains("Not connected now"), "{:?}", info(r.ui()));
    assert_eq!((value_of(r.ui(), "en0"), value_of(r.ui(), "Others connected")), ("On".into(), "0".into()));
    r.e.link["peers"] = json!(2);
    r.later();
    assert_eq!(value_of(r.ui(), "Others connected"), "2");
    assert!(r.waiting.is_empty(), "read once, not over and over");
    r.press_row("Share start and stop");
    assert_eq!(r.e.called("link.set").last().unwrap(), &json!({"startStopSync": true}));
    r.later();
    r.e.link["peers"] = json!(1);
    r.press_row("Others connected");
    assert_eq!(value_of(r.ui(), "Others connected"), "1");
    r.e.fail = vec![("link.set".into(), "the disk is full".into())];
    r.press_row("en0");
    assert!(r.danger_lines().join(" ").contains("the disk is full"));
    assert_eq!(value_of(r.ui(), "en0"), "On", "as the engine has it");
    r.e.fail.clear();
    r.press_row("stage wifi");
    r.press_row("en0");
    assert_eq!(r.e.called("link.set").last().unwrap(), &json!({"interfaces": []}));
    assert_eq!(value_of(r.ui(), "Others connected"), "Link is off");
    assert!(r.danger_lines().is_empty());
}

#[test]
fn an_engine_without_link_says_so() {
    for fail in [true, false] {
        let mut r = Rig::desktop("link-none");
        r.e.link = json!({"available": false, "startStopSync": false, "peers": 0, "interfaces": [{"name": "en0", "address": "", "thisComputer": false, "chosen": false}]});
        if fail {
            r.e.fail = vec![("link.get".into(), "Method not found".into())];
        }
        r.page(Id::Link);
        assert_eq!(labels(r.ui()), ["Ableton Link"]);
        assert_eq!(value_of(r.ui(), "Ableton Link"), "Not on this engine");
        r.press_row("Ableton Link");
        assert!(r.e.called("link.set").is_empty());
    }
}

// While a change is out every choice is faint and a second is ignored; the line says what is being done (D7).
#[test]
fn while_a_change_is_out_the_page_waits() {
    let mut r = Rig::desktop("audio-wait");
    r.page(Id::Audio);
    r.press_row("Output");
    let (_, items) = r.menu.take().unwrap();
    let menu::Kind::Choice(id) = items[1].kind else { panic!() };
    r.e.busy = 1; // the engine takes its time: asked again
    r.c.chosen(id);
    assert_eq!(r.said(), "Opening it...");
    assert!(rows(r.ui()).iter().all(|x| x.off), "every row is faint");
    r.press_row("Buffer size");
    assert!(r.menu.is_none(), "no list while a change is out");
    r.settle();
    r.later_all();
    assert_eq!(r.said(), "");
    assert_eq!(r.e.called("audio.set").len(), 2, "refused as busy, then asked again, and once");
    r.press_row("Sample rate");
    r.choose("96000 Hz");
    assert_eq!(r.e.called("audio.set").last().unwrap(), &json!({"sampleRate": 96000}));
}

// A rate the engine applies after its answer (the real engine's answer still has the old one) is corrected by the status that
// follows, which makes the page list again, once; the devices coming or going, and the device changing elsewhere, do the same
// (D4, D9).
#[test]
fn a_new_rate_is_shown_when_the_status_says_it_changed() {
    let mut r = Rig::desktop("audio-rate");
    r.page(Id::Audio);
    r.status();
    r.press_row("Sample rate");
    r.choose("96000 Hz");
    assert_eq!(value_of(r.ui(), "Sample rate"), "48000 Hz ›", "the answer has the old rate, as the real engine's does");
    r.e.calls.clear();
    r.status();
    assert_eq!(r.e.methods(), ["audio.devices"]);
    assert_eq!(value_of(r.ui(), "Sample rate"), "96000 Hz ›");
    r.status();
    assert_eq!(r.e.methods(), ["audio.devices"], "once");
    r.e.audio.rate = 44100; // the device went to another rate by itself
    r.status();
    assert_eq!(r.e.methods(), ["audio.devices", "audio.devices"]);
    assert_eq!(value_of(r.ui(), "Sample rate"), "44100 Hz ›");
    // The devices came or went elsewhere.
    r.e.audio.outputs.push(dev("Headphone Amp", &[48000], &[128]));
    r.e.list += 1;
    r.status();
    r.press_row("Output");
    assert!(r.menu_labels().1.contains(&"Headphone Amp".to_string()));
}

// A device that does not open is refused with the engine's reason under what was changed, and the devices are listed
// again as they are: the last device plays on (D8, D11).
#[test]
fn a_device_that_does_not_open_leaves_the_last_one() {
    let mut r = Rig::desktop("audio-refused");
    r.page(Id::Audio);
    r.e.audio.cannot_open = vec![("Studio Interface".into(), "Studio Interface is in use by another program".into())];
    r.press_row("Output");
    r.choose("Studio Interface");
    assert_eq!(r.e.methods().last().unwrap(), "audio.devices", "listed again");
    assert_eq!(value_of(r.ui(), "Output"), "Built-in Output ›", "the last one plays");
    assert_eq!(r.danger_lines(), wrapped("Studio Interface is in use by another program"));
    assert_eq!(r.said(), "");
    // Chosen again once it can be opened: the refusal is gone.
    r.e.audio.cannot_open.clear();
    r.press_row("Output");
    r.choose("Studio Interface");
    assert!(r.danger_lines().is_empty());
}

// A device the profile or the engine fixes cannot be changed, and says so; the rate and buffer size still can (D2, D6, D10, D11).
#[test]
fn a_fixed_device_is_shown_so_and_cannot_be_changed() {
    let mut r = Rig::new("audio-null", None, Fake::null());
    r.page(Id::Audio);
    assert!(rows(r.ui())[0].off, "the output is faint");
    r.press_row("Output");
    assert!(r.menu.is_none());
    assert_eq!(info(r.ui()), [vec!["Output".to_string()], wrapped("No audio device: started with --audio null.")].concat());
    r.press_row("Buffer size");
    assert_eq!(r.menu_labels().1.len(), 4);
    r.choose("256 samples (5.3 ms)");
    assert_eq!(r.e.called("audio.set"), [json!({"bufferSize": 256})]);
    r.e.audio.source = "profile".into();
    r.e.audio.fixed = true;
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(info(r.ui()), [vec!["Output".to_string()], wrapped("Fixed by the device profile: its channels are wired to this device.")].concat());
    // The listing fails.
    r.e.fail = vec![("audio.devices".into(), "no audio engine".into())];
    r.page(Id::Appearance);
    r.page(Id::Audio);
    assert_eq!(r.danger_lines(), wrapped("The devices could not be read: no audio engine"));
    assert_eq!(value_of(r.ui(), "Output"), "null ›", "what was read before stays");
}

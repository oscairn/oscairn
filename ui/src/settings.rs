// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user's choices the shell reads, in the configuration folder
//! (hosts/standalone/Theme.cpp): `appearance.txt`, the theme chosen, and `top-bar.json`, what the
//! top bar's resource section and shortcuts show, which the Settings app's Top bar page writes. Read at
//! start.

use crate::topbar::{MeterSettings, Show};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// OSCAIRN_CONFIG_HOME, else the platform's place for Oscairn's settings, as Theme.cpp has it.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OSCAIRN_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return Some(dir.into());
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Oscairn")); // the engine's, as on macOS
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Application Support/Oscairn"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or(home.join(".config"));
    Some(base.join("Oscairn"))
}

/// OSCAIRN_DATA_HOME, else the platform's place for Oscairn's data, as the engine has it
/// (core/control/src/library.cpp): where the apps keep their state (AppData/<app id>).
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OSCAIRN_DATA_HOME").filter(|d| !d.is_empty()) {
        return Some(dir.into());
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Oscairn"));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Application Support/Oscairn"));
    }
    let base = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or(home.join(".local/share"));
    Some(base.join("oscairn"))
}

/// A factory reset asked for (RFC 0038): the engine does it at its start (core/factory-reset), which may be after this
/// program has read its settings, so they go here too. The rest, and the request itself, are the engine's to remove.
pub fn reset_if_asked(data: &Path, config: &Path) {
    if oscairn_factory_reset::pending(data).is_some() {
        for why in oscairn_factory_reset::clear_settings(config) {
            eprintln!("oscairn-ui: factory reset: not removed: {why}");
        }
    }
}

fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(config_dir()?.join(name)).ok()
}

/// The settings this app reads at its start, of the ones a backup holds.
const RESTORED: [&str; 9] =
    ["appearance.txt", "home.json", "keyboard.txt", "library-view.txt", "routing-view.txt", "start.txt", "tab-placement.txt", "top-bar.json", "windows.json"];

/// A restore waiting for this start (RFC 0038): the engine puts it in place at its own start, but this app reads its settings
/// and themes before then, so it takes those itself, by the same rule (core/package/rust/src/backup/apply.rs): the ones here
/// are replaced only when the restore says so. The engine takes what is left, a theme to be replaced among it.
pub fn take_restored(data: &std::path::Path, config: &std::path::Path) {
    if oscairn_factory_reset::pending(data).is_some() {
        return; // the engine resets first, then restores: what is taken now would be removed again
    }
    let stage = data.join(".restore");
    let ready = std::fs::read(stage.join("ready.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let Some(ready) = ready else { return };
    let _ = std::fs::create_dir_all(config.join("themes"));
    for name in RESTORED {
        let to = config.join(name);
        if ready["settings"] == true || !to.exists() {
            let _ = std::fs::rename(stage.join("files/Settings").join(name), to); // most are not in the backup
        }
    }
    for theme in std::fs::read_dir(stage.join("files/themes")).into_iter().flatten().flatten() {
        let to = config.join("themes").join(theme.file_name());
        if !to.exists() {
            let _ = std::fs::rename(theme.path(), to);
        }
    }
}

/// The theme the user chose, by its id; empty: none chosen.
pub fn chosen_theme() -> String {
    read("appearance.txt").unwrap_or_default().trim().to_string()
}

/// Whether the Play screen's "No MIDI device" hint was dismissed: the line "hint dismissed" of
/// keyboard.txt, which the JUCE app's on-screen keyboards keep (KeyboardWindow.cpp, Keyboards).
pub fn keyboard_hint_dismissed() -> bool {
    read("keyboard.txt").is_some_and(|t| t.lines().any(|l| l.trim() == "hint dismissed"))
}

/// Keeps the hint dismissed: the line goes first, as the JUCE app writes it, and the windows' places
/// after it stay.
pub fn dismiss_keyboard_hint() -> std::io::Result<()> {
    let Some(dir) = config_dir() else { return Ok(()) };
    let rest = read("keyboard.txt").unwrap_or_default();
    if rest.lines().any(|l| l.trim() == "hint dismissed") {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    crate::settings_look::write_atomic(&dir.join("keyboard.txt"), &format!("hint dismissed\n{rest}"))
}

/// How the Library and the sound chooser list: library-view.txt, which the JUCE app's library pane keeps beside the theme choice
/// (LibraryPane.cpp, `viewPreference`): the words "compact" or "comfortable" and "pills" or "list". Returns (compact, pills).
pub fn library_view() -> (bool, bool) {
    #[cfg(test)]
    if let Some(v) = test_view::get() {
        return v;
    }
    let text = read("library-view.txt").unwrap_or_default();
    let words: Vec<&str> = text.split_whitespace().collect();
    (words.contains(&"compact"), words.contains(&"pills"))
}

/// The file's words for a choice, as the JUCE pane writes them.
pub fn library_view_text(compact: bool, pills: bool) -> String {
    format!("{}{}", if compact { "compact" } else { "comfortable" }, if pills { " pills" } else { " list" })
}

/// Keeps both choices of the library view (compact rows, the sidebar as pills).
pub fn keep_library_view(compact: bool, pills: bool) -> std::io::Result<()> {
    #[cfg(test)]
    if test_view::set(compact, pills) {
        return Ok(());
    }
    let Some(dir) = config_dir() else { return Ok(()) };
    std::fs::create_dir_all(&dir)?;
    crate::settings_look::write_atomic(&dir.join("library-view.txt"), &library_view_text(compact, pills))
}

/// In the tests every thread has its own library view, not the file in the one folder the tests share (they run side by side and
/// the choice changes the Library's layout); a test that means the file switches it on for its thread.
#[cfg(test)]
pub mod test_view {
    use std::cell::Cell;
    thread_local! {
        static VIEW: Cell<Option<(bool, bool)>> = const { Cell::new(Some((false, false))) };
    }
    pub fn get() -> Option<(bool, bool)> {
        VIEW.with(Cell::get)
    }
    pub fn set(compact: bool, pills: bool) -> bool {
        VIEW.with(|v| {
            let mine = v.get().is_some();
            if mine {
                v.set(Some((compact, pills)));
            }
            mine
        })
    }
    /// This thread reads and writes the real file (true), or its own choice again, as at first (false).
    pub fn file(on: bool) {
        VIEW.with(|v| v.set(if on { None } else { Some((false, false)) }));
    }
}

/// Whether Routing shows parts collapsed: the line of routing-view.txt, which the JUCE app's Routing
/// page keeps beside the theme choice (PartsView.cpp, `routingPreference`); collapsed unless it says "expanded".
pub fn routing_collapsed() -> bool {
    read("routing-view.txt").is_none_or(|t| t.trim() != "expanded")
}

/// Keeps the choice of Routing's "Parts collapsed" as the JUCE app writes it.
pub fn keep_routing_collapsed(collapsed: bool) {
    let Some(dir) = config_dir() else { return };
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = crate::settings_look::write_atomic(&dir.join("routing-view.txt"), if collapsed { "collapsed\n" } else { "expanded\n" });
    }
}

/// How the tempo popup changes the tempo (#471), in tempo-change.txt: also what a scene's tempo starts with.
pub fn tempo_change() -> crate::tempo::Change {
    crate::tempo::Change::read(&read("tempo-change.txt").unwrap_or_default())
}

/// Keeps it; one that cannot be written holds while the popup is open.
pub fn keep_tempo_change(change: crate::tempo::Change) {
    let Some(dir) = config_dir() else { return };
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("tempo-change.txt"), change.text());
    }
}

/// Whether the control popup (issue #513) shows while a physical control moves: the line of
/// control-popup.txt, which the Settings' Start page keeps beside the theme choice; on unless it says "off".
pub fn control_popup() -> bool {
    read("control-popup.txt").is_none_or(|t| t.trim() != "off")
}

/// Whether the on-screen keyboard is offered (#992): the line of on-screen-keyboard.txt, which the Settings' Start page
/// keeps beside the control popup's; "on" or "off", anything else the profile's `default`.
pub fn on_screen_keyboard(default: bool) -> bool {
    parse_switch(read("on-screen-keyboard.txt").as_deref(), default)
}

/// A switch's file: "on" or "off", else (missing or unknown) `default`.
pub fn parse_switch(text: Option<&str>, default: bool) -> bool {
    match text.map(str::trim) {
        Some("on") => true,
        Some("off") => false,
        _ => default,
    }
}

/// The person's Tab placement (RFC 0051), as the Settings' Appearance page keeps it in tab-placement.txt and names it; the
/// first, Automatic, is the default: the theme's placement, else the screen's context.
pub const TAB_PLACEMENTS: [(crate::TabPlacement, &str, &str); 4] =
    [(crate::TabPlacement::Auto, "automatic", "Automatic"), (crate::TabPlacement::Top, "top", "Top"), (crate::TabPlacement::Side, "side", "Side"), (crate::TabPlacement::Bottom, "bottom", "Bottom")];

/// The placement a word of tab-placement.txt keeps; anything unknown reads as Automatic.
pub fn parse_tab_placement(word: &str) -> crate::TabPlacement {
    TAB_PLACEMENTS.iter().find(|p| p.1 == word.trim()).map_or(crate::TabPlacement::Auto, |p| p.0)
}

/// The person's Tab placement from tab-placement.txt (Settings, Appearance); Automatic the default.
pub fn tab_placement() -> crate::TabPlacement {
    parse_tab_placement(&read("tab-placement.txt").unwrap_or_default())
}

/// What Oscairn opens to at start, as the Settings' Start page keeps it: the word in start.txt beside the theme ...
/// (`start.txt`, like appearance.txt); the shell reads it after the splash, and the default keeps opening Home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartPage {
    Home,
    Setlist,
    Performance,
    Library,
}

impl StartPage {
    /// The word the file keeps; anything unknown reads as Home.
    pub fn parse(word: &str) -> StartPage {
        match word {
            "setlist" => StartPage::Setlist,
            "performance" => StartPage::Performance,
            "library" => StartPage::Library,
            _ => StartPage::Home,
        }
    }

    /// The word start.txt keeps for this choice.
    pub fn word(self) -> &'static str {
        match self {
            StartPage::Home => "home",
            StartPage::Setlist => "setlist",
            StartPage::Performance => "performance",
            StartPage::Library => "library",
        }
    }

    /// What the Settings' Start page names the choice.
    pub fn name(self) -> &'static str {
        match self {
            StartPage::Home => "Home",
            StartPage::Setlist => "Setlist",
            StartPage::Performance => "Performance",
            StartPage::Library => "Library",
        }
    }
}

/// What Oscairn opens to at start, from start.txt (the Settings' Start page keeps it); Home the default.
pub fn start_page() -> StartPage {
    #[cfg(test)]
    if let Some(p) = test_start::get() {
        return p;
    }
    StartPage::parse(&read("start.txt").unwrap_or_default())
}

/// In the tests every thread has its own start page, not the file in the one folder the tests share (they run side by
/// side, the choice tells the shell where to open, and one test's choice must not move another's): a test that means
/// it switches it on for its thread; None reads the file.
#[cfg(test)]
pub mod test_start {
    use std::cell::Cell;
    thread_local! {
        static PAGE: Cell<Option<super::StartPage>> = const { Cell::new(None) };
    }
    pub fn get() -> Option<super::StartPage> {
        PAGE.with(Cell::get)
    }
    pub fn set(page: Option<super::StartPage>) {
        PAGE.with(|p| p.set(page))
    }
}

/// The profile's meter settings with the user's over them, each of `cpu` and `ram` on its own.
pub fn top_bar(profile: MeterSettings) -> MeterSettings {
    let Some(doc) = read("top-bar.json").and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return profile };
    over(profile, &doc)
}

pub fn over(base: MeterSettings, doc: &Value) -> MeterSettings {
    let pick = |key: &str, was: Show| doc[key].as_str().and_then(Show::parse).unwrap_or(was);
    MeterSettings { cpu: pick("cpu", base.cpu), ram: pick("ram", base.ram) }
}

/// The shortcuts the top bar shows after the open apps (#942), as app ids of the shell's own, in order.
pub const SHORTCUTS: [&str; 2] = ["oscairn.performance", "oscairn.library"];

/// The user's shortcuts in `top-bar.json`, else `SHORTCUTS`.
pub fn top_bar_shortcuts() -> Vec<&'static str> {
    shortcuts(&read("top-bar.json").and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(Value::Null))
}

/// `shortcuts`, a list of app ids: those of the shell's own apps (home.rs's APPS), each once; no list, the default; an empty
/// list, none.
pub fn shortcuts(doc: &Value) -> Vec<&'static str> {
    let Some(list) = doc["shortcuts"].as_array() else { return SHORTCUTS.to_vec() };
    let mut out: Vec<&'static str> = vec![];
    for id in list.iter().filter_map(Value::as_str) {
        if let Some(app) = crate::home::APPS.iter().find(|a| a.id == id).filter(|a| !out.contains(&a.id)) {
            out.push(app.id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_choice_goes_over_the_profiles_one_meter_at_a_time() {
        let profile = MeterSettings { cpu: Show::Both, ram: Show::Bar };
        let doc: Value = serde_json::from_str(r#"{"cpu":"percent","ram":"sideways"}"#).unwrap();
        assert_eq!(over(profile, &doc), MeterSettings { cpu: Show::Percent, ram: Show::Bar }); // an odd value leaves the profile's
        assert_eq!(over(profile, &Value::Null), profile);
    }

    #[test]
    fn over_keeps_the_profile_for_a_missing_or_wrong_typed_field() {
        let profile = MeterSettings { cpu: Show::Both, ram: Show::Bar };
        // A missing key, and fields that are not the documented words, leave each meter alone.
        for doc in [
            r#"{}"#,
            r#"{"cpu":3,"ram":false}"#,
            r#"{"cpu":null,"ram":[1]}"#,
            r#"{"cpu":{"bar":true}}"#,
            r#"{"cpu":"","ram":"  "}"#,
        ] {
            let doc: Value = serde_json::from_str(doc).unwrap();
            assert_eq!(over(profile, &doc), profile, "doc {doc}");
        }
        // An unknown word is not a choice (the JUCE app writes "none", "bar", "percent", "both").
        let doc: Value = serde_json::from_str(r#"{"cpu":"banana"}"#).unwrap();
        assert_eq!(over(profile, &doc), profile);
    }

    #[test]
    fn over_takes_each_meter_on_its_own() {
        let profile = MeterSettings { cpu: Show::Bar, ram: Show::Bar };
        // A real choice moves just the meter it names; the other stays on the profile's.
        let doc: Value = serde_json::from_str(r#"{"cpu":"both","ram":"nonsense"}"#).unwrap();
        assert_eq!(over(profile, &doc), MeterSettings { cpu: Show::Both, ram: Show::Bar });
        let doc: Value = serde_json::from_str(r#"{"ram":"none"}"#).unwrap();
        assert_eq!(over(profile, &doc), MeterSettings { cpu: Show::Bar, ram: Show::None });
    }

    #[test]
    fn shortcuts_are_known_apps_once_each_and_default_to_performance_and_library() {
        let of = |t: &str| shortcuts(&serde_json::from_str::<Value>(t).unwrap());
        assert_eq!(of("{}"), ["oscairn.performance", "oscairn.library"], "no list: the default");
        assert_eq!(of(r#"{"shortcuts":"oscairn.library"}"#), SHORTCUTS, "not a list: the default");
        assert_eq!(of(r#"{"shortcuts":[]}"#), Vec::<&str>::new(), "an empty list: none");
        assert_eq!(of(r#"{"shortcuts":["oscairn.setlist",3,"com.example.x","oscairn.setlist","oscairn.performance"]}"#), ["oscairn.setlist", "oscairn.performance"]);
    }

    #[test]
    fn a_reset_asked_for_clears_the_settings_before_they_are_read_and_leaves_the_rest_to_the_engine() {
        use oscairn_factory_reset::{pending, request, Mode};
        let root = std::env::temp_dir().join(format!("oscairn-ui-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (data, config) = (root.join("data"), root.join("config"));
        std::fs::create_dir_all(data.join("Performances")).unwrap();
        std::fs::create_dir_all(config.join("themes")).unwrap();
        std::fs::write(config.join("appearance.txt"), "evening-glass").unwrap();
        reset_if_asked(&data, &config);
        assert!(config.join("appearance.txt").is_file(), "none asked for");
        request(&data, Some(Mode::Everything)).unwrap();
        reset_if_asked(&data, &config);
        assert!(!config.join("appearance.txt").exists());
        assert!(data.join("Performances").is_dir() && config.join("themes").is_dir(), "an engine may be running");
        assert_eq!(pending(&data), Some(Mode::Everything), "the engine still does it");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn library_view_text_has_the_words_in_order() {
        assert_eq!(library_view_text(true, true), "compact pills");
        assert_eq!(library_view_text(true, false), "compact list");
        assert_eq!(library_view_text(false, true), "comfortable pills");
        assert_eq!(library_view_text(false, false), "comfortable list");
    }
}

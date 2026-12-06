// SPDX-License-Identifier: AGPL-3.0-or-later
//! The user's choices the shell reads, in the configuration folder
//! (hosts/standalone/Theme.cpp): `appearance.txt`, the theme chosen, and `top-bar.json`, what the
//! top bar's resource section shows, which the Settings app's Top bar page writes. Read at
//! start.

use crate::topbar::{MeterSettings, Show};
use serde_json::Value;
use std::path::PathBuf;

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

fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(config_dir()?.join(name)).ok()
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
    std::fs::write(dir.join("keyboard.txt"), format!("hint dismissed\n{rest}"))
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
    std::fs::write(dir.join("library-view.txt"), library_view_text(compact, pills))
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
        let _ = std::fs::write(dir.join("routing-view.txt"), if collapsed { "collapsed\n" } else { "expanded\n" });
    }
}

/// Whether the control popup (issue #513) shows while a physical control moves: the line of
/// control-popup.txt, which the Settings' Start page keeps beside the theme choice; on unless it says "off".
pub fn control_popup() -> bool {
    read("control-popup.txt").is_none_or(|t| t.trim() != "off")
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
    fn library_view_text_has_the_words_in_order() {
        assert_eq!(library_view_text(true, true), "compact pills");
        assert_eq!(library_view_text(true, false), "compact list");
        assert_eq!(library_view_text(false, true), "comfortable pills");
        assert_eq!(library_view_text(false, false), "comfortable list");
    }
}

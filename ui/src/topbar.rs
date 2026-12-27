// SPDX-License-Identifier: AGPL-3.0-or-later
//! The top bar's figures (RFC 0030): where the musician is, the open Performance and its scene,
//! the tempo, and the resource section: how full the CPU is and how much memory is in use, each
//! as a bar, a percent, both or neither (the profile's `screens[].topBar`, the user's
//! `top-bar.json` over it). Kept as what is shown: whole percents, tempo text, so a change too
//! small to see changes nothing and draws nothing.

use crate::profile::Clock;
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    None,
    Bar,
    Percent,
    Both,
}

impl Show {
    pub fn parse(text: &str) -> Option<Show> {
        Some(match text {
            "none" => Show::None,
            "bar" => Show::Bar,
            "percent" => Show::Percent,
            "both" => Show::Both,
            _ => return None,
        })
    }
    pub fn bar(self) -> bool {
        matches!(self, Show::Bar | Show::Both)
    }
    pub fn percent(self) -> bool {
        matches!(self, Show::Percent | Show::Both)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeterSettings {
    pub cpu: Show,
    pub ram: Show,
}

impl Default for MeterSettings {
    fn default() -> Self {
        MeterSettings { cpu: Show::Both, ram: Show::Both }
    }
}

/// Green, yellow or red, as the JUCE top bar colors the load (Launcher.cpp: 75% and 90%).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Normal,
    High,
    Full,
}

/// A meter as shown: a whole percent, 0 to 100, or None while not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meter(pub Option<u8>);

impl Meter {
    fn of(fraction: f64) -> Meter {
        Meter(fraction.is_finite().then(|| (fraction * 100.).round().clamp(0., 100.) as u8))
    }
    pub fn level(self) -> Level {
        match self.0 {
            Some(p) if p >= 90 => Level::Full,
            Some(p) if p >= 75 => Level::High,
            _ => Level::Normal,
        }
    }
}

/// How full the CPU is: session.status's `cpuLoad`, the audio device callback's share of each
/// block's time (JUCE's getCpuUsage, the figure the JUCE top bar shows). 100% is a callback that
/// takes the whole block: the next block is late and the audio glitches.
pub fn cpu(status: &Value) -> Meter {
    status["cpuLoad"].as_f64().map(Meter::of).unwrap_or_default()
}

/// How much memory is in use: the device's memory (the profile's compute.memory, else the
/// budget's `device`) less what the system has available (memory.state's `systemAvailable`,
/// Linux's MemAvailable less CmaFree), as a share of the device's. 100% is nothing left available. Not known
/// where the engine cannot tell what is available (macOS) or nothing says the device's memory.
pub fn ram(memory: &Value, device_bytes: u64) -> Meter {
    let total = if device_bytes > 0 { device_bytes } else { memory["device"].as_u64().unwrap_or(0) };
    match memory["systemAvailable"].as_u64() {
        Some(available) if available > 0 && total > 0 => Meter::of(1. - available as f64 / total as f64),
        _ => Meter(None),
    }
}

/// transport.get's tempo, as the JUCE top bar writes it.
pub fn tempo(transport: &Value) -> String {
    transport["tempo"].as_f64().filter(|t| t.is_finite()).map(|t| format!("{t:.1} BPM")).unwrap_or_default()
}

/// performance.info's name; an open Performance without one is Untitled, as in the JUCE app.
pub fn performance(info: &Value) -> String {
    match info["name"].as_str() {
        Some("") => "Untitled".into(),
        Some(name) => name.into(),
        None => String::new(),
    }
}

/// graph.get's scene playing, by its name.
pub fn scene(graph: &Value) -> String {
    let id = &graph["scene"];
    graph["scenes"].as_array().and_then(|s| s.iter().find(|s| &s["id"] == id)).and_then(|s| s["name"].as_str()).unwrap_or_default().into()
}

/// The local time as the bar shows it ("14:05") and how long until it changes; no text while the device does not know
/// the time: a clock never set (an RTC after its battery died starts in 1970 or 2000), a time server not reached yet.
pub fn clock(source: Clock) -> Option<(String, Duration)> {
    if source == Clock::None {
        return None;
    }
    let (year, hour, minute, second) = local_time()?;
    let known = year >= 2026 && (source == Clock::Rtc || synchronized());
    Some((if known { format!("{hour:02}:{minute:02}") } else { String::new() }, Duration::from_secs(60 - second.min(59))))
}

#[cfg(unix)]
fn local_time() -> Option<(i32, i32, i32, u64)> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let now = libc::time_t::try_from(now).ok()?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: localtime_r reads `now` and writes `tm`, both of this function's; zeroed is a valid tm.
    let tm = unsafe { !libc::localtime_r(&now, tm.as_mut_ptr()).is_null() }.then(|| unsafe { tm.assume_init() })?;
    Some((tm.tm_year + 1900, tm.tm_hour, tm.tm_min, tm.tm_sec.max(0) as u64))
}

// A device runs Linux; a computer shows its own clock.
#[cfg(not(unix))]
fn local_time() -> Option<(i32, i32, i32, u64)> {
    None
}

/// Whether a time server has set the system's clock.
#[cfg(target_os = "linux")]
fn synchronized() -> bool {
    // SAFETY: a zeroed timex asks for nothing to be changed; adjtimex fills it in.
    let state = unsafe { libc::adjtimex(&mut std::mem::zeroed()) };
    state >= 0 && state != libc::TIME_ERROR
}
#[cfg(not(target_os = "linux"))]
fn synchronized() -> bool {
    false
}

/// Whether keys are held on a MIDI input (session.status's `heldNotes`; source 0 is the built-in keys and the screen's).
/// shortcut: a dot for keys held, not a blink per message (knobs, clock and a note shorter than a status, a quarter
/// second, are not seen), until the engine counts the messages of each input.
pub fn midi(status: &Value) -> bool {
    status["heldNotes"].as_array().into_iter().flatten().any(|h| h["source"].as_i64().is_some_and(|s| s != 0) && h["keys"].as_array().is_some_and(|k| !k.is_empty()))
}

/// What an action of the top bar does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    Undo,
    Redo,
    /// Save to the library; the Performance's name on the bar is Save As New.
    Save,
    /// Reload fresh: the open Performance rebuilt from its saved files (`performance.reload`), asked about first when it has unsaved edits. Menu-only.
    Reload,
    /// A new, empty Performance in place of the open one (`performance.new`), asked about first when it has unsaved edits. Menu-only.
    New,
    /// The playing scene's setup (Play's only).
    Scene,
    /// Learn (Play's, on a device with knobs): a control moved on the panel plays what is touched next.
    Learn,
    /// What Play shows, the strips, the controls or both (the Performance's own, issue #513). Menu-only.
    PlayView,
    /// Play's way into the Parts list: the Edit view of the JUCE app.
    Edit,
    /// The Parts list's way back to Play.
    Play,
    /// Record: starts a take of Main and the notes, or ends the one recording (the JUCE RecordButtons').
    Record,
    /// Capture: saves the last seconds of the retroactive buffer as a take.
    Capture,
    /// The screen's own action `n` (`Tool`): Search, Routing's three buttons, the Mixer's pagers.
    Tool(usize),
}

/// An action of the screen shown that is not Undo, Redo or Save: the top bar carries it, first among the actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub label: String,
    pub enabled: bool,
    /// A toggle that is on now.
    pub on: bool,
    /// What the bar draws in place of the label (`BarAction.icon`, an `icon` const), 0 for the label itself.
    pub icon: i32,
}

/// The bar's icons for actions (`BarAction.icon` in topbar.slint); the label stays the accessible name (#962).
pub mod icon {
    pub const UNDO: i32 = 1;
    pub const REDO: i32 = 2;
    pub const RECORD: i32 = 3;
    pub const CAPTURE: i32 = 4;
    pub const SAVE: i32 = 6;
    pub const PLAY: i32 = 7;
    pub const STOP: i32 = 8;
    pub const RENAME: i32 = 9;
    pub const DELETE: i32 = 10;
}

impl Tool {
    pub fn new(label: impl Into<String>) -> Tool {
        Tool { label: label.into(), enabled: true, on: false, icon: 0 }
    }
}

/// One action as the bar lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Act {
    pub what: Do,
    pub label: String,
    pub enabled: bool,
    pub on: bool,
    /// Never a button of the bar, whatever its width: only the "More" menu has it.
    pub menu_only: bool,
}

/// The title the bar shows for a path of what is open, as the options it chooses from, longest first: the whole
/// path, then each with one more leading part dropped and "… › " in its place (at most four).
pub fn path_options(parts: &[String]) -> Vec<String> {
    let parts: Vec<&str> = parts.iter().map(String::as_str).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return vec![String::new()];
    }
    (0..parts.len().min(4))
        .map(|k| {
            // The last option always keeps the last part, whatever the depth.
            let k = if k == 3 { parts.len() - 1 } else { k };
            if k == 0 {
                parts.join(" › ")
            } else {
                format!("… › {}", parts[k..].join(" › "))
            }
        })
        .collect()
}

/// What undo and redo would now do, by the edit's name (edit.history; empty: nothing).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub undo: String,
    pub redo: String,
}

impl History {
    pub fn read(v: &Value) -> History {
        History { undo: v["undo"].as_str().unwrap_or_default().into(), redo: v["redo"].as_str().unwrap_or_default().into() }
    }
}

/// The actions the Performance app's screens offer, as the JUCE Edit view's header names them
/// (PartsView.cpp: "Undo <edit>", Redo, Save): each with its label and whether it can be used now.
/// Play also has "Scene": the setup of the scene playing (the JUCE menu, here a screen), "Learn" where the
/// device has knobs and "Edit", which opens the Parts list; the Parts list has "Play", which goes back (the
/// JUCE Edit / Play toggle). See `then`.
pub fn actions(history: &History, then: Vec<(Do, String)>) -> Vec<(Do, String, bool)> {
    let named = |what: &str, name: &str| if name.is_empty() { what.to_string() } else { format!("{what} {name}") };
    let mut list = vec![(Do::Undo, named("Undo", &history.undo), !history.undo.is_empty()), (Do::Redo, named("Redo", &history.redo), !history.redo.is_empty()), (Do::Save, "Save".into(), true)];
    list.extend(then.into_iter().map(|(what, label)| (what, label, true)));
    list
}

/// The actions that follow Undo, Redo and Save: on Play Scene, Learn (`learn`: whether it is on now; none:
/// the device has no knobs to learn) and, last, Edit; on the Parts list Play.
pub fn then(play: bool, parts: bool, learn: Option<bool>) -> Vec<(Do, String)> {
    match (play, parts) {
        (true, _) => {
            let mut list = vec![(Do::Scene, "Scene".to_string())];
            if let Some(on) = learn {
                list.push((Do::Learn, if on { "Learning" } else { "Learn" }.to_string()));
            }
            list.push((Do::Edit, "Edit".to_string()));
            list
        }
        (_, true) => vec![(Do::Play, "Play".to_string())],
        _ => vec![],
    }
}

/// A take being recorded, as the JUCE record buttons (Recording.cpp, RecordButtons) show it: the
/// time the first take waiting for its start or recording has run, "m:ss", and whether its writer
/// is behind (`behind`: the disk is slow).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    /// The take recording: what Record ends.
    pub take: u64,
    pub time: String,
    pub behind: bool,
}

/// record.get's or record.takes' answer: the first take `waiting` or `recording` (Engine::recordingTake), its time
/// from the frames written and the sample rate (a take with no rate is 0:00); None for no take.
pub fn recording(takes: &Value) -> Option<Recording> {
    let take = takes["takes"].as_array()?.iter().find(|t| matches!(t["state"].as_str(), Some("recording" | "waiting")))?;
    let seconds = match (take["frames"].as_f64(), take["sampleRate"].as_f64()) {
        (Some(frames), Some(rate)) if rate > 0. => (frames / rate).floor().max(0.) as u64,
        _ => 0,
    };
    Some(Recording { take: take["take"].as_u64().unwrap_or(0), time: format!("{}:{:02}", seconds / 60, seconds % 60), behind: take["behind"].as_bool().unwrap_or(false) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cpu_is_the_callbacks_share_of_the_block() {
        assert_eq!(cpu(&json!({"cpuLoad": 0.234})), Meter(Some(23)));
        assert_eq!(cpu(&json!({"cpuLoad": 1.7})), Meter(Some(100))); // late callbacks: full, not past it
        assert_eq!(cpu(&json!({"cpuLoad": -1})), Meter(Some(0)));
        assert_eq!(cpu(&json!({})), Meter(None));
        assert_eq!((Meter(Some(74)).level(), Meter(Some(75)).level(), Meter(Some(90)).level()), (Level::Normal, Level::High, Level::Full));
    }

    #[test]
    fn ram_is_what_is_not_available_of_the_devices_memory() {
        const MIB: u64 = 1 << 20;
        let memory = json!({"systemAvailable": 248 * MIB, "device": 0});
        assert_eq!(ram(&memory, 992 * MIB), Meter(Some(75)));
        assert_eq!(ram(&json!({"systemAvailable": 100 * MIB, "device": 400 * MIB}), 0), Meter(Some(75))); // the budget's device
        assert_eq!(ram(&json!({"systemAvailable": 0}), 992 * MIB), Meter(None)); // macOS: not known
        assert_eq!(ram(&json!({"systemAvailable": 2000 * MIB}), 992 * MIB), Meter(Some(0)));
        assert_eq!(ram(&memory, 0), Meter(None)); // nothing says the device's memory
    }

    #[test]
    fn the_clock_shows_only_a_time_that_is_known() {
        assert_eq!(clock(Clock::None), None, "nothing to wake for");
        #[cfg(unix)]
        {
            let (text, next) = clock(Clock::Rtc).unwrap();
            let (h, m) = text.split_once(':').unwrap();
            assert!(text.len() == 5 && h.parse::<u8>().unwrap() < 24 && m.parse::<u8>().unwrap() < 60, "{text}");
            assert!((1..=60).contains(&next.as_secs()), "{next:?}");
        }
    }

    #[test]
    fn the_midi_mark_is_for_keys_of_an_input() {
        let held = |source: i64, keys: Value| midi(&json!({"heldNotes": [{"source": source, "keys": keys}]}));
        assert!(held(3, json!([60])) && !held(0, json!([60])) && !held(3, json!([])));
        assert!(!midi(&json!({})) && !midi(&json!({"heldNotes": 2})) && !midi(&json!({"heldNotes": [1, null]})));
    }

    #[test]
    fn names_and_tempo() {
        assert_eq!(tempo(&json!({"tempo": 120})), "120.0 BPM");
        assert_eq!(tempo(&json!({})), "");
        assert_eq!((performance(&json!({"name": ""})), performance(&json!({"name": "Strings"}))), ("Untitled".into(), "Strings".into()));
        let graph = json!({"scene": 2, "scenes": [{"id": 1, "name": "Verse"}, {"id": 2, "name": "Chorus"}]});
        assert_eq!((scene(&graph), scene(&json!({"scene": 9}))), ("Chorus".into(), String::new()));
    }

    #[test]
    fn a_take_recording_is_its_time_and_whether_the_disk_is_slow() {
        let takes = json!({"takes": [
            {"take": 1, "state": "done", "frames": 480000, "sampleRate": 48000},
            {"take": 2, "state": "recording", "frames": 48000 * 75 + 100, "sampleRate": 48000, "behind": true},
        ]});
        assert_eq!(recording(&takes), Some(Recording { take: 2, time: "1:15".into(), behind: true }));
        assert_eq!(recording(&json!({"takes": [{"take": 3, "state": "waiting"}]})), Some(Recording { take: 3, time: "0:00".into(), behind: false }));
        assert_eq!(recording(&json!({"takes": [{"take": 1, "state": "finishing", "frames": 5}, {"take": 2, "state": "failed"}]})), None, "a take finishing is not recording");
        assert_eq!((recording(&json!({"takes": []})), recording(&json!({}))), (None, None));
    }

    #[test]
    fn show_parses_the_four_choices() {
        let all: Vec<_> = ["none", "bar", "percent", "both", "Both"].iter().map(|s| Show::parse(s)).collect();
        assert_eq!(all, [Some(Show::None), Some(Show::Bar), Some(Show::Percent), Some(Show::Both), None]);
        assert!(Show::Both.bar() && Show::Both.percent() && !Show::Bar.percent() && !Show::Percent.bar() && !Show::None.bar());
    }

    #[test]
    fn a_wrong_typed_or_missing_figure_is_unknown() {
        assert_eq!(cpu(&json!({"cpuLoad": "90%"})), Meter(None), "a string is not the load");
        assert_eq!(tempo(&json!({"tempo": "120"})), "", "a non-number tempo is not shown");
        assert_eq!(tempo(&json!({"tempo": null})), "");
        assert_eq!((performance(&json!({})), performance(&json!({"name": 5}))), (String::new(), String::new()), "no name, or one not a string");
        assert_eq!((scene(&json!({"scene": 1})), scene(&json!({"scenes": []}))), (String::new(), String::new()), "no scenes list");
        assert_eq!(scene(&json!({"scene": 1, "scenes": [{"id": 1}]})), "", "a scene without a name");
    }

    #[test]
    fn then_lists_the_screens_own_actions() {
        use Do::*;
        let play = |on| vec![(Scene, "Scene".to_string()), (Learn, (if on { "Learning" } else { "Learn" }).to_string()), (Edit, "Edit".to_string())];
        assert_eq!(then(true, false, Some(true)), play(true));
        assert_eq!(then(true, false, Some(false)), play(false));
        assert_eq!(then(true, false, None), vec![(Scene, "Scene".to_string()), (Edit, "Edit".to_string())], "no knobs: no Learn");
        assert_eq!(then(false, true, None), vec![(Play, "Play".to_string())], "the Parts list goes back to Play");
        assert_eq!(then(true, true, Some(true)), play(true), "on Play Scene, whatever Parts says");
        assert_eq!(then(false, false, Some(true)), vec![]);
    }

    #[test]
    fn undo_redo_save_come_before_the_screens_own_actions() {
        use Do::*;
        let cut = actions(&History::default(), vec![]);
        assert_eq!(cut, vec![(Undo, "Undo".into(), false), (Redo, "Redo".into(), false), (Save, "Save".into(), true)], "nothing to undo or redo is named plain and dead");
        let history = History { undo: "Volume of Keys".into(), redo: "Mute".into() };
        assert_eq!(actions(&history, vec![]), vec![(Undo, "Undo Volume of Keys".into(), true), (Redo, "Redo Mute".into(), true), (Save, "Save".into(), true)]);
        assert_eq!(actions(&History::default(), then(true, false, None)), vec![(Undo, "Undo".into(), false), (Redo, "Redo".into(), false), (Save, "Save".into(), true), (Scene, "Scene".into(), true), (Edit, "Edit".into(), true)], "Scene and Edit follow Save");
    }

    #[test]
    fn history_reads_the_names_or_nothing() {
        assert_eq!(History::read(&json!({"undo": "Delete", "redo": ""})), History { undo: "Delete".into(), redo: String::new() });
        assert_eq!(History::read(&json!({})), History::default());
        assert_eq!(History::read(&json!({"undo": 7, "redo": ["x"]})), History::default(), "wrong-typed names are nothing");
    }

    #[test]
    fn a_wrong_typed_take_is_still_shown() {
        assert_eq!(recording(&json!({"takes": "none"})), None, "no list is no take");
        assert_eq!(recording(&json!({"takes": [{"state": "recording", "frames": 5, "sampleRate": 0}]})), Some(Recording { take: 0, time: "0:00".into(), behind: false }), "no rate is 0:00");
        assert_eq!(recording(&json!({"takes": [{"state": "recording", "frames": -5, "sampleRate": 48000, "behind": "yes"}]})), Some(Recording { take: 0, time: "0:00".into(), behind: false }), "negative frames are 0:00, a non-bool behind is false");
    }
}

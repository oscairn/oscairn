// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Recorder app (issue #284; hosts/standalone/Recording.cpp, the JUCE Recordings screen, was the reference): the
//! takes with name, length, date and size; play, rename, delete and export of the one under the cursor; the choice of
//! what a new take records; the capture buffer's length and the storage left on the line under the list.
//!
//! Record and Capture are the top bar's, on every screen as the JUCE bar has them: this screen adds Play, Rename, Delete,
//! Export and Record... (the choice of what is recorded: Main and the notes, every device output, or one part or bus,
//! as `record.start`'s taps allow). On the shared list screen (`browser.rs`) as the Settings app is, with no tabs. Without
//! touch: the dial and the left knob walk the takes, a press plays (or stops) the take, the right knob scrolls the
//! panel, Cancel drops the cursor, then goes back. Export chooses a folder (a USB drive's, say) on the Library's
//! file chooser; the engine copies the take there (`record.export`).
//!
//! Nothing waits on the engine: a request goes out and its answer comes back as `reply`; one refused as busy (`-32009`)
//! is asked again in a moment. The takes are read again when the engine says a take changed (the `record` topic).

use crate::browser::{Browser, Nav};
use crate::client::{Error, BUSY};
use crate::library::files::{self, After, Files, Pressed, Want};
use crate::menu;
use crate::nav::Action;
use crate::topbar::{icon, Tool};
use crate::{InfoLine, SettingData, Shell};
use serde_json::{json, Value};
use std::time::Duration;

/// What a request is for, so its answer goes where it belongs.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Takes,
    Storage,
    /// An action: the line it says when the engine did it.
    Do(String),
    /// An export asked for, for the take of this name; and its job asked after.
    Export(String),
    ExportJob(String),
}

/// A request as the shell sends it, kept whole so a busy engine's refusal can be answered by asking it again.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub step: Step,
    pub method: &'static str,
    pub params: Value,
}

pub struct Send {
    pub call: Call,
    pub after: Option<Duration>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Back,
    /// Text asked for on the keyboard: its title and what it starts with.
    Prompt(String, String),
}

/// One take, as `record.takes` lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Take {
    pub id: u64,
    pub folder: String,
    pub state: String,
    pub files: Vec<String>,
    pub frames: u64,
    pub rate: f64,
    pub bytes: u64,
    pub playing: bool,
    pub behind: bool,
    pub gaps: usize,
    pub error: String,
}

impl Take {
    pub fn from_json(v: &Value) -> Option<Take> {
        Some(Take {
            id: v["take"].as_u64()?,
            folder: v["folder"].as_str().unwrap_or_default().to_string(),
            state: v["state"].as_str().unwrap_or_default().to_string(),
            files: v["files"].as_array().map(|f| f.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default(),
            frames: v["frames"].as_u64().unwrap_or(0),
            rate: v["sampleRate"].as_f64().unwrap_or(0.),
            bytes: v["bytes"].as_u64().unwrap_or(0),
            playing: v["playing"].as_bool().unwrap_or(false),
            behind: v["behind"].as_bool().unwrap_or(false),
            gaps: v["overruns"].as_array().map_or(0, Vec::len),
            error: v["error"].as_str().unwrap_or_default().to_string(),
        })
    }

    /// Being written: waiting for its start, recording or closing its files.
    pub fn live(&self) -> bool {
        matches!(self.state.as_str(), "recording" | "waiting" | "finishing")
    }

    fn folder_name(&self) -> &str {
        self.folder.rsplit('/').next().unwrap_or_default()
    }

    /// "2026-11-01 21-04-17 Open Road": the time a take's folder is named by, and the rest.
    fn stamped(name: &str) -> bool {
        let b = name.as_bytes();
        b.len() >= 19 && b[4] == b'-' && b[10] == b' ' && b[..19].iter().all(|c| c.is_ascii_digit() || *c == b'-' || *c == b' ')
    }

    pub fn name(&self) -> String {
        let folder = self.folder_name();
        let name = if Take::stamped(folder) { folder[19..].trim() } else { folder.trim() };
        if name.is_empty() { "Untitled".into() } else { name.into() }
    }

    /// "Nov 1, 2026, 21:04" from the folder's time; a take named by its number has none.
    pub fn date(&self) -> String {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let f = self.folder_name();
        if !Take::stamped(f) {
            return "No date".into();
        }
        let n = |a: usize, b: usize| f[a..b].parse::<usize>().unwrap_or(0);
        format!("{} {}, {}, {}:{}", MONTHS[n(5, 7).clamp(1, 12) - 1], n(8, 10), n(0, 4), &f[11..13], &f[14..16])
    }

    pub fn length(&self) -> String {
        if self.rate > 0. { clock(self.frames as f64 / self.rate) } else { "?".into() }
    }

    fn playable(&self) -> bool {
        !self.live() && self.files.iter().any(|f| f.ends_with(".wav"))
    }

    fn row(&self) -> SettingData {
        let mut parts = vec![];
        match self.state.as_str() {
            _ if self.playing => parts.push("Playing".to_string()),
            "recording" => parts.push("Recording".into()),
            "waiting" => parts.push("Waiting".into()),
            "finishing" => parts.push("Saving".into()),
            "failed" => parts.push("Failed".into()),
            _ => {}
        }
        parts.extend([self.length(), self.date(), files::size_text(self.bytes)]);
        SettingData { label: self.name().into(), value: parts.join(" · ").into(), kind: 2, off: self.state == "failed", ..Default::default() }
    }

    fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { text: t.into(), ..Default::default() };
        let mut lines = vec![head(&self.name()), line(self.date()), line(format!("Length {}", self.length())), line(format!("Size {}", files::size_text(self.bytes)))];
        if self.live() {
            lines.push(line(match self.state.as_str() { "waiting" => "Waiting for its start", "finishing" => "Saving its files", _ => "Recording now" }.into()));
        }
        if self.behind {
            lines.push(line("The disk is slow".into()));
        }
        if self.gaps > 0 {
            lines.extend(crate::settings_app::said(&format!("{} {} where the disk fell behind", self.gaps, if self.gaps == 1 { "gap" } else { "gaps" })));
        }
        if self.state == "failed" {
            lines.extend(crate::settings_app::failed(&format!("Failed{}", if self.error.is_empty() { String::new() } else { format!(": {}", self.error) })));
        }
        if !self.files.is_empty() {
            lines.push(head("Files"));
            lines.extend(self.files.iter().map(|f| line(f.clone())));
        }
        lines.push(head("Folder"));
        lines.extend(files::wrap_path(&self.folder, crate::library::INFO_WIDTH).into_iter().map(line));
        lines
    }
}

/// "3:07" from seconds.
pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// What a question, a menu or the keyboard opened is for.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    None,
    Rename(u64),
    Delete(u64),
    Record,
}

pub struct Screen {
    b: Browser,
    /// Newest first.
    takes: Vec<Take>,
    /// Whether the engine has answered once: until then the list says it is reading.
    loaded: bool,
    storage: Option<(u64, u64)>,
    /// The take states last seen, so the storage is read again only when a take began or ended.
    seen: Option<Vec<(u64, String)>>,
    /// A line about the last action.
    note: String,
    /// The parts and buses (`graph.get`), by ID, name and whether a bus; and how many device outputs.
    parts: Vec<(u64, String, bool)>,
    outputs: usize,
    /// What a menu's choices record.
    choices: Vec<Vec<Value>>,
    pending: Pending,
    /// The chooser of the folder an export goes to, and the take it is for.
    files: Option<(Files, u64)>,
    /// Where the chooser starts instead of a drive's mount point (tests choose it).
    start: Option<std::path::PathBuf>,
    /// The export running: its job and the take's name.
    exporting: Option<(u64, String)>,
    menu: Option<(String, Vec<menu::Item>)>,
    notice: Option<(String, String, Vec<String>)>,
    active: bool,
    pub out: Vec<Send>,
}

impl Screen {
    pub fn new(ui: &Shell) -> Screen {
        Screen { b: Browser::new(ui), takes: vec![], loaded: false, storage: None, seen: None, note: String::new(), parts: vec![], outputs: 0, choices: vec![], pending: Pending::None, files: None, start: None, exporting: None, menu: None, notice: None, active: false, out: vec![] }
    }

    fn ask(&mut self, step: Step, method: &'static str, params: Value) {
        self.out.push(Send { call: Call { step, method, params }, after: None });
    }

    fn read(&mut self) {
        self.ask(Step::Takes, "record.takes", json!({}));
    }

    /// The app opens: the takes and the storage read.
    pub fn open(&mut self) {
        self.b.reset();
        self.files = None;
        self.pending = Pending::None;
        self.note.clear();
        self.seen = None; // the first takes read asks the storage
        self.read();
        self.show();
    }

    pub fn shown(&mut self) {
        self.active = true;
        self.b.install();
        self.show();
    }

    pub fn hidden(&mut self) {
        self.active = false;
        self.b.hidden();
        self.files = None;
    }

    /// A take changed (the `record` topic): the takes again.
    pub fn changed(&mut self) {
        if self.active {
            self.read();
        }
    }

    /// The Performance's parts and buses and the device's outputs, for the choice of what to record.
    pub fn graph(&mut self, graph: &Value) {
        self.parts = graph["parts"].as_array().map_or(vec![], |p| p.iter().filter_map(|p| Some((p["id"].as_u64()?, p["name"].as_str().unwrap_or_default().to_string(), p["input"]["kind"] == "bus"))).collect());
        self.outputs = graph["audioOutputs"].as_array().map_or(0, Vec::len);
    }

    /// Tests: the folder the export chooser starts in.
    #[cfg(test)]
    pub fn set_start(&mut self, dir: std::path::PathBuf) {
        self.start = Some(dir);
    }

    pub fn at_top(&self) -> bool {
        self.b.at_top()
    }

    pub fn path(&self) -> Vec<String> {
        let mut path = vec!["Recordings".to_string()];
        if self.files.is_some() {
            path.push("Export to".into());
        }
        path
    }

    fn selected(&self) -> Option<&Take> {
        if self.files.is_some() {
            return None;
        }
        self.b.cursor.at.and_then(|i| self.takes.get(i))
    }

    fn message(&self) -> String {
        if !self.note.is_empty() {
            return self.note.clone();
        }
        match self.storage {
            Some((free, capacity)) => format!("{} free of {}", files::size_text(free), files::size_text(capacity)),
            None => String::new(),
        }
    }

    /// The list, the panel and the line under them, each row set only when it changed.
    pub fn show(&mut self) {
        if !self.active {
            return;
        }
        let (rows, info, noun) = match &self.files {
            Some((f, _)) => (f.rows(), f.info(), "Item"),
            None => {
                let rows: Vec<SettingData> = self.takes.iter().map(Take::row).collect();
                let info = match self.selected() {
                    Some(t) => t.info(),
                    None => self.summary(),
                };
                (rows, info, "Take")
            }
        };
        let title = self.path().last().cloned().unwrap_or_default();
        self.b.show("", &title, noun, rows, info);
        let message = if self.files.is_some() { String::new() } else { self.message() };
        self.b.say(&message);
    }

    fn summary(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let mut lines = vec![head("Recordings")];
        if !self.loaded {
            lines.extend(crate::settings_app::said("Reading the recordings..."));
        } else if self.takes.is_empty() {
            lines.extend(crate::settings_app::said("No recordings yet. Record, or Capture what was just played, from the top bar."));
        } else {
            let total: u64 = self.takes.iter().map(|t| t.bytes).sum();
            lines.extend(crate::settings_app::said(&format!("{} {}, {}", self.takes.len(), if self.takes.len() == 1 { "take" } else { "takes" }, files::size_text(total))));
        }
        lines
    }

    // ---- the top bar ----

    pub fn bar_tools(&self) -> Vec<Tool> {
        if self.files.is_some() {
            return vec![];
        }
        let t = self.selected();
        let closed = t.is_some_and(|t| !t.live());
        let tool = |label: &str, enabled: bool| Tool { label: label.into(), enabled, on: false, icon: 0 };
        let playing = t.is_some_and(|t| t.playing);
        vec![
            Tool { icon: if playing { icon::STOP } else { icon::PLAY }, ..tool(if playing { "Stop" } else { "Play" }, t.is_some_and(Take::playable)) },
            Tool { icon: icon::RENAME, ..tool("Rename", closed) },
            Tool { icon: icon::DELETE, ..tool("Delete", closed) },
            if self.exporting.is_some() { tool("Cancel export", true) } else { tool("Export", t.is_some_and(|t| closed && !t.files.is_empty())) },
            tool("Record...", true),
        ]
    }

    pub fn tool(&mut self, i: usize) -> Outcome {
        if !self.bar_tools().get(i).is_some_and(|t| t.enabled) {
            return Outcome::Stay;
        }
        self.note.clear();
        let take = self.selected().cloned();
        let mut out = Outcome::Stay;
        match (i, take) {
            (0, Some(t)) => self.play(&t),
            (1, Some(t)) => {
                self.pending = Pending::Rename(t.id);
                out = Outcome::Prompt(format!("Rename {}", t.name()), t.name());
            }
            (2, Some(t)) => {
                self.pending = Pending::Delete(t.id);
                self.notice = Some((format!("Delete {}?", t.name()), "Its files are removed from your recordings.".into(), vec!["Delete".into(), "Cancel".into()]));
            }
            (3, _) if self.exporting.is_some() => {
                let job = self.exporting.as_ref().map_or(0, |e| e.0);
                self.ask(Step::Do("Canceling the export...".into()), "record.exportCancel", json!({"job": job}));
            }
            (3, Some(t)) => self.files = Some((Files::new(self.start.clone().unwrap_or_else(start_dir), Want::Folder, "", "", After::Folder, &format!("Export {} to", t.name())), t.id)),
            (4, _) => self.record_menu(),
            _ => {}
        }
        if self.files.is_some() {
            self.b.reset_cursor();
        }
        self.show();
        out
    }

    fn play(&mut self, t: &Take) {
        let (take, says) = if t.playing { (0, String::new()) } else { (t.id, format!("Playing {}.", t.name())) };
        self.ask(Step::Do(says), "record.play", json!({"take": take}));
    }

    /// What a new take can record: Main and the notes, every device output, each part and bus.
    fn record_menu(&mut self) {
        let mut items = vec![menu::Item::choice("Main and the notes played", 0)];
        self.choices = vec![vec![]];
        if self.outputs > 1 {
            items.push(menu::Item::choice("Every device output", 1));
            self.choices.push((0..self.outputs).map(|port| json!({"kind": "output", "port": port})).collect());
        }
        for (id, name, bus) in &self.parts {
            items.push(menu::Item::choice(format!("{}: {}", if *bus { "Bus" } else { "Part" }, if name.is_empty() { "Untitled" } else { name }), self.choices.len()));
            self.choices.push(vec![json!({"kind": "part", "part": id})]);
        }
        self.pending = Pending::Record;
        self.menu = Some(("Record".into(), items));
    }

    /// A choice of the menu: a take starts recording it.
    pub fn chosen(&mut self, id: usize) {
        if std::mem::replace(&mut self.pending, Pending::None) != Pending::Record {
            return;
        }
        let Some(taps) = self.choices.get(id).cloned() else { return };
        self.note.clear();
        let params = if taps.is_empty() { json!({}) } else { json!({"taps": taps}) };
        self.ask(Step::Do("Recording.".into()), "record.start", params);
        self.show();
    }

    pub fn noticed(&mut self, choice: Option<usize>) {
        if let (Pending::Delete(id), Some(0)) = (std::mem::replace(&mut self.pending, Pending::None), choice) {
            let name = self.takes.iter().find(|t| t.id == id).map(Take::name).unwrap_or_default();
            self.ask(Step::Do(format!("{name} deleted.")), "record.delete", json!({"take": id}));
        }
        self.show();
    }

    pub fn entered(&mut self, text: &str) {
        if let Pending::Rename(id) = std::mem::replace(&mut self.pending, Pending::None) {
            let name = text.trim();
            if !name.is_empty() {
                self.ask(Step::Do(format!("Renamed to {name}.")), "record.rename", json!({"take": id, "name": name}));
            }
        }
        self.show();
    }

    pub fn not_entered(&mut self) {
        self.pending = Pending::None;
        self.show();
    }

    pub fn take_menu(&mut self) -> Option<(String, Vec<menu::Item>)> {
        self.menu.take()
    }

    pub fn take_notice(&mut self) -> Option<(String, String, Vec<String>)> {
        self.notice.take()
    }

    // ---- the keys, a press and a tap ----

    fn handle(&mut self, nav: Nav) -> Outcome {
        match nav {
            Nav::Press(at) => self.press(at),
            Nav::Pane(by) => self.b.scroll_info(by.signum()),
            Nav::Back => return self.back(),
            Nav::Dial(..) | Nav::None => {}
        }
        self.show();
        Outcome::Stay
    }

    /// A press on a take plays it, or stops it playing; in the chooser it does what the chooser's row does.
    fn press(&mut self, at: usize) {
        let Some((chooser, id)) = self.files.as_mut() else {
            self.note.clear();
            if let Some(t) = self.takes.get(at).filter(|t| t.playable()).cloned() {
                self.play(&t);
            }
            return;
        };
        let id = *id;
        match chooser.press(at) {
            Pressed::Moved => self.b.reset_cursor(),
            Pressed::Chosen(folder) => {
                self.files = None;
                self.b.reset_cursor();
                let name = self.takes.iter().find(|t| t.id == id).map(Take::name).unwrap_or_default();
                self.ask(Step::Export(name), "record.export", json!({"take": id, "folder": folder.display().to_string()}));
            }
            _ => {}
        }
    }

    /// Back: out of the folder chooser, else out of the app.
    pub fn back(&mut self) -> Outcome {
        if self.files.take().is_some() {
            self.b.reset_cursor();
            self.show();
            return Outcome::Stay;
        }
        self.show();
        Outcome::Back
    }

    /// What the screen's first and last knobs do here (issue #473).
    pub fn knobs(&self) -> [&'static str; 2] {
        self.b.knobs()
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        let nav = self.b.nav(action);
        self.handle(nav)
    }

    pub fn tap(&mut self, row: i32) -> Outcome {
        let nav = self.b.tap(row);
        self.handle(nav)
    }

    pub fn scroll_to(&mut self, first: i32) {
        self.b.scroll_to(first.max(0) as usize);
        self.show();
    }

    pub fn scroll_info(&mut self, by: i32) {
        self.b.scroll_info(by as i64);
        self.show();
    }

    pub fn step_row(&mut self, _row: i32, _by: i32) {}

    // ---- the engine's answers ----

    /// An export is asked after now and then until the engine says it ended; its progress is the line under the list.
    fn poll(&mut self, job: u64, name: String) {
        self.exporting = Some((job, name.clone()));
        self.out.push(Send { call: Call { step: Step::ExportJob(name), method: "record.exportJob", params: json!({"job": job}) }, after: Some(Duration::from_millis(250)) });
    }

    pub fn reply(&mut self, call: Call, result: Result<Value, Error>) {
        if let Err(e) = &result {
            if e.code == BUSY {
                self.out.push(Send { call, after: Some(Duration::from_millis(300)) });
                return;
            }
        }
        match (call.step, result) {
            (Step::Export(name), Ok(r)) => {
                self.note = format!("Exporting {name}...");
                self.poll(r["job"].as_u64().unwrap_or(0), name);
            }
            (Step::ExportJob(name), Ok(r)) => match r["state"].as_str() {
                Some("running") => {
                    let (copied, total) = (r["copied"].as_u64().unwrap_or(0), r["total"].as_u64().unwrap_or(0));
                    self.note = format!("Exporting {name}... {}%", (copied * 100).checked_div(total).unwrap_or(0));
                    self.poll(r["job"].as_u64().unwrap_or(0), name);
                }
                state => {
                    self.exporting = None;
                    self.note = match state {
                        Some("done") => format!("{name} exported to {}.", r["folder"].as_str().unwrap_or_default()),
                        Some("canceled") => format!("Export of {name} canceled."),
                        _ => format!("{name} was not exported: {}", r["error"].as_str().unwrap_or("the engine gave no reason")),
                    };
                }
            },
            (Step::Export(_) | Step::ExportJob(_), Err(e)) => {
                self.exporting = None;
                self.note = e.message;
            }
            (Step::Takes, Ok(r)) => self.takes_read(&r),
            (Step::Storage, Ok(r)) => self.storage = r["free"].as_u64().zip(r["capacity"].as_u64()),
            (Step::Do(says), Ok(_)) => {
                self.note = says;
                self.read(); // a take that began, ended or went changes the storage too: asked with the takes
            }
            (Step::Do(_), Err(e)) => {
                self.note = e.message;
                self.read();
            }
            (_, Err(_)) => {}
        }
        self.show();
    }

    fn takes_read(&mut self, r: &Value) {
        let keep = self.selected().map(|t| t.id);
        let mut takes: Vec<Take> = r["takes"].as_array().map_or(vec![], |t| t.iter().filter_map(Take::from_json).collect());
        takes.reverse(); // newest first
        self.takes = takes;
        self.loaded = true;
        if let Some(i) = keep.and_then(|id| self.takes.iter().position(|t| t.id == id)) {
            self.b.cursor.at = Some(i);
        }
        let seen: Vec<(u64, String)> = self.takes.iter().map(|t| (t.id, t.state.clone())).collect();
        if self.seen.as_ref() != Some(&seen) {
            self.seen = Some(seen);
            self.ask(Step::Storage, "record.storage", json!({}));
        }
    }
}

/// Where the folder chooser for an export starts: where a drive is mounted if the system has such a folder, else the
/// user's own.
pub fn start_dir() -> std::path::PathBuf {
    ["/media", "/run/media", "/Volumes"].iter().map(std::path::PathBuf::from).find(|p| p.is_dir()).unwrap_or_else(|| files::start_dir(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(folder: &str) -> Take {
        Take { id: 1, folder: folder.into(), state: "done".into(), rate: 48000., frames: 48000 * 187, bytes: 5_000_000, ..Default::default() }
    }

    #[test]
    fn a_take_is_named_and_dated_by_its_folder() {
        let t = take("/data/recordings/2026-11-01 21-04-17 Open Road");
        assert_eq!((t.name().as_str(), t.date().as_str(), t.length().as_str()), ("Open Road", "Nov 1, 2026, 21:04", "3:07"));
        let t = take("/data/recordings/2026-11-01 21-04-17 ");
        assert_eq!(t.name(), "Untitled");
        let t = take("/data/recordings/Take 0142 Open Road");
        assert_eq!((t.name().as_str(), t.date().as_str()), ("Take 0142 Open Road", "No date"));
    }

    #[test]
    fn a_take_is_read_from_the_engines_json() {
        let t = Take::from_json(&json!({"take": 7, "state": "recording", "folder": "/r/x", "files": ["Main.wav", "Notes.mid"], "frames": 96000, "sampleRate": 48000, "bytes": 1234, "playing": true, "behind": true, "overruns": [{"start": 1, "frames": 2}], "error": ""})).unwrap();
        assert_eq!((t.id, t.live(), t.playing, t.behind, t.gaps, t.bytes, t.length().as_str()), (7, true, true, true, 1, 1234, "0:02"));
        assert!(Take::from_json(&json!({"state": "done"})).is_none(), "a take with no number is not one");
        assert!(!take("/r/x").playable(), "no WAV file, nothing to play");
    }
}

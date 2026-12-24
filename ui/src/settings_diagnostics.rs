// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Diagnostics page (docs/rfcs/0038-diagnostics-backup-and-reset.md): the versions, the storage by kind,
//! the recent problems, the blocks each plugin missed and in which minute, debug logging until the restart, and the support
//! file: its parts turned on or off, read on the screen, then saved.
//!
//! The logs are read from their files (core/log/rust), so the page works with an engine that has ended; the engine is asked
//! for its version, its status and the free space. Files are read and written on a thread of their own (`Ctx::work`).

use crate::client::Error;
use crate::library::files::{self, size_text, After, Files, Pressed, Want};
use crate::settings_app::{choice, failed, faint, head, line, row, said, switch, Ctx, Page, Step as Any};
use crate::support::{self, File, Miss, Part, Sources};
use crate::{InfoLine, SettingData};
use oscairn_log::{Level as Mark, Problem};
use serde_json::{json, Value};
use std::path::PathBuf;

/// What the engine is asked for: by the page, and for the support file whose asking has the number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Release,
    Storage,
    Load,
    Support(u32, What),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Status,
    Installed,
    Graph,
    Performance,
}

/// What the page's own thread brings back; the number is the asking's, so an answer to an earlier one is dropped.
pub enum Done {
    Read(u32, Vec<Problem>, Vec<(&'static str, u64)>),
    Collected(u32, Vec<File>),
    /// The engine has had long enough to answer: a hung one is a reason for a support file, not to wait with it.
    Late(u32),
    Written(PathBuf, std::io::Result<()>),
}

enum Level {
    Top,
    Problems,
    Misses,
    /// The support file's parts, its files, one of them from a line on, and where to save it.
    Parts,
    Review,
    File(usize, usize),
    Save(Files),
}

/// Lines of a file listed at once: the list is made again at each turn of the dial.
const LINES: usize = 500;
/// How long the engine has to answer before the support file is put together without it.
const ANSWERS: std::time::Duration = std::time::Duration::from_secs(5);

/// The first list's rows that do something.
const PROBLEMS: usize = 2;
const MISSES: usize = 3;
const DEBUG: usize = 4;
const SUPPORT: usize = 5;

pub struct Diagnostics {
    /// The rings, and the data folder.
    rings: PathBuf,
    data: Option<PathBuf>,
    /// The device profile's id; on a device a save starts where drives are mounted.
    profile: String,
    on_device: bool,
    level: Level,
    asked: u32,
    /// The engine's answers still to come before the support file is put together.
    waiting: usize,
    from: Sources,
    problems: Vec<Problem>,
    misses: Vec<Miss>,
    kinds: Option<Vec<(&'static str, u64)>>,
    debug: bool,
    /// The support file's files (none: being put together), and the parts left out.
    files: Option<Vec<File>>,
    off: Vec<Part>,
    /// A file there already, asked about.
    over: Option<PathBuf>,
    writing: bool,
    said: String,
    failure: String,
    /// Tests: where the chooser starts.
    pub files_dir: Option<PathBuf>,
}

/// "12 minutes ago".
fn ago(seconds: f64) -> String {
    let many = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match seconds.max(0.) as u64 {
        0..60 => "just now".into(),
        s @ 60..3600 => many(s / 60, "minute"),
        s @ 3600..86400 => many(s / 3600, "hour"),
        s => many(s / 86400, "day"),
    }
}
fn when(p: &Problem) -> String {
    if p.earlier.is_some() { "an earlier start".into() } else { ago(oscairn_log::now() - p.line.time) }
}
fn blocks(n: u64) -> String {
    format!("{n} block{}", if n == 1 { "" } else { "s" })
}

impl Diagnostics {
    pub fn new(profile: &str, on_device: bool) -> Diagnostics {
        Diagnostics {
            rings: crate::logs::folder(),
            data: crate::settings::data_dir(),
            profile: profile.into(),
            on_device,
            level: Level::Top,
            asked: 0,
            waiting: 0,
            from: Sources::default(),
            problems: vec![],
            misses: vec![],
            kinds: None,
            debug: false,
            files: None,
            off: vec![],
            over: None,
            writing: false,
            said: String::new(),
            failure: String::new(),
            files_dir: None,
        }
    }

    #[cfg(test)]
    pub fn set_folders(&mut self, rings: PathBuf, data: PathBuf) {
        (self.rings, self.data) = (rings, Some(data));
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        let v = result.unwrap_or(Value::Null);
        match step {
            Step::Release => self.from.engine = v["release"].as_str().unwrap_or("").into(),
            Step::Storage => self.from.storage = v,
            Step::Load => self.from.status = v,
            Step::Support(asked, what) if asked == self.asked => {
                match what {
                    What::Status => self.from.status = v,
                    What::Installed => self.from.installed = v,
                    What::Graph => self.from.graph = v,
                    What::Performance => self.from.performance = v,
                }
                if self.waiting > 0 {
                    self.waiting -= 1;
                    if self.waiting == 0 {
                        self.gather(c);
                    }
                }
            }
            Step::Support(..) => {}
        }
    }

    fn gather(&mut self, c: &mut Ctx) {
        self.waiting = 0;
        let (from, asked) = (self.from.clone(), self.asked);
        c.work.push(Box::new(move || Done::Collected(asked, support::collect(&from))));
    }

    /// Another level, its cursor on `row`.
    fn go(&mut self, level: Level, row: usize, c: &mut Ctx) {
        self.level = level;
        c.cursor = Some(row);
    }

    pub fn done(&mut self, done: Done, c: &mut Ctx) {
        match done {
            Done::Read(asked, problems, kinds) if asked == self.asked => {
                self.misses = support::misses(&problems, oscairn_log::now());
                (self.problems, self.kinds) = (problems, Some(kinds));
            }
            Done::Late(asked) if asked == self.asked && self.waiting > 0 => self.gather(c),
            Done::Collected(asked, files) if asked == self.asked => self.files = Some(files),
            Done::Written(file, result) => {
                self.writing = false;
                match result {
                    Ok(()) => {
                        if matches!(self.level, Level::Save(_)) {
                            self.go(Level::Top, SUPPORT, c);
                        }
                        self.said = format!("Saved as {}", file.file_name().unwrap_or_default().to_string_lossy());
                    }
                    Err(e) => self.failure = format!("Not saved: {e}"),
                }
            }
            _ => {}
        }
    }

    /// The parts' files are read and the engine asked, all new: what is reviewed is what is written.
    fn collect(&mut self, c: &mut Ctx) {
        self.asked += 1;
        self.files = None;
        self.off = Part::ALL.into_iter().filter(|p| !p.at_first()).collect();
        self.from.rings = self.rings.clone();
        self.from.data = self.data.clone();
        self.from.profile = self.profile.clone();
        let asks = [(What::Status, "session.status"), (What::Installed, "packages.installed"), (What::Graph, "graph.get"), (What::Performance, "performance.info")];
        self.waiting = asks.len();
        (self.from.status, self.from.installed, self.from.graph, self.from.performance) = Default::default();
        c.later.push((ANSWERS, Done::Late(self.asked)));
        for (what, method) in asks {
            c.ask(Any::Diagnostics(Step::Support(self.asked, what)), method, json!({}));
        }
    }

    /// The files of the parts turned on, by their place in `files`.
    fn chosen_files(&self) -> Vec<usize> {
        self.files.iter().flatten().enumerate().filter(|(_, f)| !self.off.contains(&f.part)).map(|(i, _)| i).collect()
    }
    fn size(&self, part: Part) -> Option<u64> {
        let of: Vec<u64> = self.files.as_ref()?.iter().filter(|f| f.part == part).map(|f| f.text.len() as u64).collect();
        (!of.is_empty()).then(|| of.iter().sum())
    }

    fn save(&mut self, file: PathBuf, replace: bool, c: &mut Ctx) {
        let Some(files) = &self.files else { return };
        let files: Vec<File> = self.chosen_files().into_iter().map(|i| files[i].clone()).collect();
        self.writing = true;
        self.failure.clear();
        c.work.push(Box::new(move || {
            let result = support::write(&file, &support::archive(&files), replace);
            Done::Written(file, result)
        }));
    }

    fn top_rows(&self) -> Vec<SettingData> {
        let engine = if self.from.engine.is_empty() { "Unknown" } else { &self.from.engine };
        let free = self.from.storage["free"].as_u64().map_or("Unknown".into(), |b| format!("{} free", size_text(b)));
        let missed: u64 = self.misses.iter().map(|m| m.blocks).sum();
        vec![
            row("Versions", format!("Oscairn {}, engine {engine}", crate::logs::RELEASE)),
            row("Storage", free),
            choice("Recent problems", if self.problems.is_empty() { "None".into() } else { self.problems.len().to_string() }),
            choice("Missed blocks, last 24 hours", if missed == 0 { "None".into() } else { missed.to_string() }),
            switch("Debug logging until restart", self.debug),
            choice("Create support file", ""),
        ]
    }

    fn top_info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![];
        match at {
            Some(1) => {
                lines.push(head("Storage"));
                if let (Some(free), Some(all)) = (self.from.storage["free"].as_u64(), self.from.storage["capacity"].as_u64()) {
                    lines.push(line(&format!("{} free of {}", size_text(free), size_text(all))));
                }
                match &self.kinds {
                    None => lines.push(line("Reading...")),
                    Some(kinds) => lines.extend(kinds.iter().map(|(k, b)| line(&format!("{k}: {}", size_text(*b))))),
                }
            }
            Some(PROBLEMS) => {
                lines.push(head("Recent problems"));
                lines.extend(said("What went wrong in this start and the last ones: Oscairn's own warnings and errors, and the plugins'."));
            }
            Some(MISSES) => {
                lines.push(head("Missed blocks"));
                lines.extend(said("How often a plugin was not ready in time for its block of audio, by minute. A plugin that misses often needs a larger audio buffer or a lighter setting."));
                let s = &self.from.status;
                for (name, key) in [("Audio device underruns", "audioUnderruns"), ("Blocks played late", "lateBlocks"), ("Blocks played silent", "silentBlocks")] {
                    if let Some(n) = s[key].as_u64() {
                        lines.push(line(&format!("{name}: {n}")));
                    }
                }
            }
            Some(DEBUG) => {
                lines.push(head("Debug logging"));
                lines.extend(said("Keeps the detailed lines too, in memory only, until the restart. Turn it on when asked to, then make the problem happen again."));
            }
            Some(SUPPORT) => {
                lines.push(head("Support file"));
                lines.extend(said("One file to attach to a report. You choose what goes in and can read all of it before it is saved. Nothing is sent anywhere."));
            }
            _ => {
                lines.push(head("Versions"));
                lines.push(line(&format!("Oscairn {}", crate::logs::RELEASE)));
                lines.push(line(&format!("Engine {}", if self.from.engine.is_empty() { "unknown" } else { &self.from.engine })));
                lines.extend(said(&support::system()));
                lines.push(line(&format!("Profile {}", if self.profile.is_empty() { "desktop" } else { &self.profile })));
                lines.push(line(&format!("Started {}", ago(oscairn_log::now()))));
            }
        }
        lines
    }
}

impl Page for Diagnostics {
    fn open(&mut self, c: &mut Ctx) {
        self.level = Level::Top;
        self.asked += 1;
        self.waiting = 0;
        (self.files, self.over) = (None, None);
        self.said.clear();
        self.failure.clear();
        self.debug = oscairn_log::debug(&self.rings);
        c.ask(Any::Diagnostics(Step::Release), "packages.preinstalled", json!({}));
        c.ask(Any::Diagnostics(Step::Storage), "record.storage", json!({}));
        c.ask(Any::Diagnostics(Step::Load), "session.status", json!({}));
        let (asked, rings, data) = (self.asked, self.rings.clone(), self.data.clone().unwrap_or_default());
        c.work.push(Box::new(move || Done::Read(asked, oscairn_log::problems(&rings, &data.join("Logs")), support::storage(&data))));
    }

    fn rows(&self) -> Vec<SettingData> {
        match &self.level {
            Level::Top => self.top_rows(),
            Level::Problems if self.problems.is_empty() => vec![row("No problems", "")],
            Level::Problems => self.problems.iter().map(|p| row(p.line.text.as_str(), when(p))).collect(),
            Level::Misses if self.misses.is_empty() => vec![row("No missed blocks", "")],
            Level::Misses => {
                let now = oscairn_log::now();
                self.misses.iter().map(|m| row(m.plugin.as_str(), format!("{}, {}", blocks(m.blocks), ago(now - m.minute as f64 * 60.)))).collect()
            }
            Level::Parts => {
                let mut rows: Vec<SettingData> = Part::ALL
                    .into_iter()
                    .map(|p| match self.size(p) {
                        Some(b) => switch(format!("{} ({})", p.title(), size_text(b)), !self.off.contains(&p)),
                        None => faint(row(p.title(), if self.files.is_none() { "Reading..." } else { "Not there" })),
                    })
                    .collect();
                let review = choice("Review and save", "");
                rows.push(if self.chosen_files().is_empty() { faint(review) } else { review });
                rows
            }
            Level::Review => {
                let mut rows = vec![choice("Save", "")];
                for f in self.chosen_files().into_iter().filter_map(|i| self.files.as_ref()?.get(i)) {
                    rows.push(choice(f.name.as_str(), size_text(f.text.len() as u64)));
                }
                rows
            }
            Level::File(i, from) => {
                let lines = self.files.iter().flatten().nth(*i).map_or("", |f| f.text.as_str()).lines();
                let mut lines = lines.skip(*from);
                let mut rows: Vec<SettingData> = Vec::new();
                if *from > 0 {
                    rows.push(choice("Earlier lines", ""));
                }
                rows.extend(lines.by_ref().take(LINES).map(|l| row(l.replace(char::is_control, " "), "")));
                if lines.next().is_some() {
                    rows.push(choice("Later lines", ""));
                }
                rows
            }
            Level::Save(f) => f.rows(),
        }
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = match &self.level {
            Level::Top => self.top_info(at),
            Level::Problems => match at.and_then(|a| self.problems.get(a)) {
                None => vec![],
                Some(p) => {
                    let mut lines = vec![head(if p.line.level == Mark::Error { "Error" } else { "Warning" })];
                    lines.extend(said(&p.line.text));
                    lines.push(line(&format!("From {}, {}", p.line.source, when(p))));
                    lines
                }
            },
            Level::Misses => match at.and_then(|a| self.misses.get(a)) {
                None => vec![],
                Some(m) => {
                    let mut lines = vec![head("Missed blocks")];
                    lines.extend(said(&m.plugin));
                    lines.push(line(&format!("{} in minute {}", blocks(m.blocks), m.minute)));
                    lines.push(line("counted from this start"));
                    lines
                }
            },
            Level::Parts => match at.and_then(|a| Part::ALL.get(a)) {
                Some(p) => {
                    let mut lines = vec![head(p.title())];
                    lines.extend(said(p.says()));
                    lines
                }
                None => {
                    let mut lines = vec![head("Support file")];
                    lines.extend(said("Never in it: signing keys, passwords of addresses, samples. Read it before you send it."));
                    lines
                }
            },
            Level::Review => {
                let mut lines = vec![head("What will be saved")];
                lines.extend(said("Open a file to read it. Names of Performances, Sounds and devices may be in it; to leave a part out, go back."));
                lines
            }
            Level::File(..) => match at.and_then(|a| self.rows().get(a).map(|r| r.label.to_string())) {
                Some(text) => said(&text),
                None => vec![],
            },
            Level::Save(f) => f.info(),
        };
        if !self.failure.is_empty() {
            lines.extend(failed(&self.failure));
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        self.said.clear();
        self.failure.clear();
        match &mut self.level {
            Level::Top => match at {
                PROBLEMS => self.go(Level::Problems, 0, c),
                MISSES => self.go(Level::Misses, 0, c),
                DEBUG => match oscairn_log::set_debug(&self.rings, !self.debug) {
                    Ok(()) => self.debug = !self.debug,
                    Err(e) => self.failure = format!("Not changed: {e}"),
                },
                SUPPORT => {
                    self.go(Level::Parts, 0, c);
                    self.collect(c);
                }
                _ => {}
            },
            Level::Problems | Level::Misses => {}
            Level::Parts => match Part::ALL.get(at) {
                Some(p) if self.size(*p).is_some() => match self.off.iter().position(|o| o == p) {
                    Some(i) => drop(self.off.remove(i)),
                    None => self.off.push(*p),
                },
                None if !self.chosen_files().is_empty() => self.go(Level::Review, 0, c),
                _ => {}
            },
            Level::Review if at == 0 => {
                let dir = self.files_dir.clone().unwrap_or_else(|| if self.on_device { crate::recorder::start_dir() } else { files::start_dir(false) });
                // The chooser's own purpose is the Library's; this page takes its answer itself.
                let to = Files::new(dir, Want::Save, "zip", &support::name(&self.profile), After::Install, "Save the support file");
                self.go(Level::Save(to), 0, c);
            }
            Level::Review => {
                if let Some(i) = self.chosen_files().get(at - 1) {
                    self.go(Level::File(*i, 0), 0, c);
                }
            }
            Level::File(i, from) => {
                let last = usize::from(*from > 0) + LINES;
                let more = self.files.iter().flatten().nth(*i).is_some_and(|f| f.text.lines().nth(*from + LINES).is_some());
                if at == 0 && *from > 0 {
                    *from -= LINES;
                    c.cursor = Some(0);
                } else if at == last && more {
                    *from += LINES;
                    c.cursor = Some(0);
                }
            }
            Level::Save(_) if self.writing => {}
            Level::Save(f) => match f.press(at) {
                Pressed::AskName => c.prompt = Some(("Name".into(), f.name.clone())),
                Pressed::Chosen(file) if std::fs::symlink_metadata(&file).is_ok() => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    c.notice = Some(("Replace the file?".into(), format!("{name} is there already."), vec!["Replace".into(), "Cancel".into()]));
                    self.over = Some(file);
                }
                Pressed::Chosen(file) => self.save(file, false, c),
                Pressed::Nothing | Pressed::Moved | Pressed::Named => {}
            },
        }
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        if let Some(file) = self.over.take().filter(|_| choice == Some(0)) {
            self.save(file, true, c);
        }
    }

    fn entered(&mut self, text: &str, _c: &mut Ctx) {
        if let Level::Save(f) = &mut self.level {
            // A name, not a path.
            f.name = text.trim().replace(['/', '\\'], "-");
        }
    }

    fn status(&mut self, status: &Value, _c: &mut Ctx) {
        // What is collected stays as it was reviewed.
        self.from.status = status.clone();
    }

    fn back(&mut self, c: &mut Ctx) -> bool {
        self.failure.clear();
        let (level, row) = match self.level {
            Level::Top => return false,
            Level::Problems => (Level::Top, PROBLEMS),
            Level::Misses => (Level::Top, MISSES),
            Level::Parts => (Level::Top, SUPPORT),
            Level::Review => (Level::Parts, Part::ALL.len()),
            Level::File(i, _) => (Level::Review, 1 + self.chosen_files().iter().position(|f| *f == i).unwrap_or(0)),
            Level::Save(_) => (Level::Review, 0),
        };
        self.go(level, row, c);
        true
    }

    fn path(&self) -> Vec<String> {
        let mut path: Vec<String> = match self.level {
            Level::Top => vec![],
            Level::Problems => vec!["Recent problems".into()],
            Level::Misses => vec!["Missed blocks".into()],
            _ => vec!["Support file".into()],
        };
        match &self.level {
            Level::Review => path.push("Review".into()),
            Level::Save(_) => path.push("Save".into()),
            Level::File(i, _) => path.extend(self.files.iter().flatten().nth(*i).map(|f| f.name.clone())),
            _ => {}
        }
        path
    }

    fn noun(&self) -> &'static str {
        match self.level {
            Level::Problems => "Problems",
            Level::File(..) => "Lines",
            Level::Review | Level::Save(_) => "Files",
            _ => "Diagnostics",
        }
    }

    fn message(&self) -> String {
        if self.writing { "Saving...".into() } else { self.said.clone() }
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Update page (RFC 0028, #219; ui/SETTINGS-APP.md, "U"), on a device whose profile says Oscairn updates
//! itself there (`install.update` `bundle-swap`, the FANTOM-07's): look for a signed update online or on a USB drive, install
//! it, or go back to the version before. Everything is `system.update`: a word asks for the work, which goes on outside the
//! engine while the instrument plays, and the page asks how it is until it is done. Nothing changes before the next power-on,
//! and the user's content is never part of it (#220).

use crate::client::Error;
use crate::settings_app::{choice, failed, faint, head, row, said, Ctx, Page, Step as Any};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(300);

/// The rows, always these and in this order: one that came or went would move another under the cursor between two presses.
const VERSION: usize = 0;
const ONLINE: usize = 1;
const DRIVE: usize = 2;
const INSTALL: usize = 3;
const PREVIOUS: usize = 4;
const NEXT: usize = 5;

/// What is asked for, by the row that says so while it lasts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Work {
    Status,
    Check,
    Look,
    /// Install what a check found.
    Download,
    /// Install what a look at the drive found.
    Usb,
    Previous,
}

impl Work {
    fn word(self) -> &'static str {
        match self {
            Work::Status => "status",
            Work::Check => "check",
            Work::Look => "look",
            Work::Download => "download",
            Work::Usb => "usb",
            Work::Previous => "previous",
        }
    }

    fn row(self) -> (usize, &'static str) {
        match self {
            Work::Status => (VERSION, "Working..."),
            Work::Check => (ONLINE, "Checking..."),
            Work::Look => (DRIVE, "Checking..."),
            Work::Download | Work::Usb => (INSTALL, "Installing..."),
            Work::Previous => (PREVIOUS, "Getting ready..."),
        }
    }
}

/// An answer's place: one asked for before the page was opened again is not taken.
#[derive(Clone, Debug, PartialEq)]
pub struct Step(u32);

#[derive(Default)]
pub struct Update {
    turn: u32,
    /// What is being done; none: at rest.
    doing: Option<Work>,
    /// The last answer (docs/control-protocol.md, `system.update`'s `state`); null until one came.
    state: Value,
    /// The newer release found, and what installs it.
    found: Option<(String, Work)>,
    /// The last check or look, and that it found nothing newer.
    nothing: Option<Work>,
    error: String,
    asking: Option<Work>,
}

impl Update {
    fn text(&self, field: &str) -> &str {
        self.state[field].as_str().unwrap_or_default()
    }

    fn start(&mut self, work: Work, c: &mut Ctx) {
        self.turn = self.turn.wrapping_add(1);
        self.doing = Some(work);
        self.error.clear();
        c.ask(Any::Update(Step(self.turn)), "system.update", json!({"do": work.word()}));
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        if step.0 != self.turn {
            return;
        }
        let r = match result {
            Ok(r) if r["busy"] == true => {
                c.ask_after(POLL, Any::Update(step), "system.update", json!({}));
                return;
            }
            Ok(r) => r,
            Err(e) => {
                self.doing = None;
                self.error = e.message;
                return;
            }
        };
        self.doing = None;
        if r["supported"] != true {
            self.error = "This engine cannot install updates.".into();
            return;
        }
        self.state = r["state"].clone();
        self.error = self.text("error").to_string();
        let work = match self.text("did") {
            "check" => Work::Check,
            "look" => Work::Look,
            "download" => Work::Download,
            "usb" => Work::Usb,
            "previous" => Work::Previous,
            _ => Work::Status,
        };
        match work {
            Work::Check | Work::Look => {
                let release = self.text("available").to_string();
                self.nothing = (release.is_empty() && self.error.is_empty()).then_some(work);
                self.found = (!release.is_empty()).then(|| (release, if work == Work::Check { Work::Download } else { Work::Usb }));
            }
            Work::Download | Work::Usb if self.error.is_empty() => self.found = None,
            _ => {}
        }
    }

    /// The work the rows show: not the status read again as the page opens, which is over in a moment.
    fn shown(&self) -> Option<Work> {
        self.doing.filter(|w| *w != Work::Status || self.state.is_null())
    }

    /// Whether anything can be installed or gone back to: at rest, and the user's content outside the system.
    fn ready(&self) -> bool {
        self.shown().is_none() && self.state.is_object() && self.text("blocked").is_empty()
    }
}

impl Page for Update {
    fn open(&mut self, c: &mut Ctx) {
        self.asking = None;
        match self.doing {
            // Still at it, or it ended with nobody asking: its row goes on saying so.
            Some(_) => {
                self.turn = self.turn.wrapping_add(1);
                c.ask(Any::Update(Step(self.turn)), "system.update", json!({}));
            }
            None => self.start(Work::Status, c),
        }
    }

    fn rows(&self) -> Vec<SettingData> {
        let or = |text: &str, none: &str| if text.is_empty() { none.to_string() } else { text.to_string() };
        let looked = |work: Work| if self.nothing == Some(work) { "Nothing newer" } else { "" };
        let install = self.found.as_ref().map_or("", |f| f.0.as_str());
        let previous = self.text("previous");
        let gone = |r: SettingData, off: bool| if off { faint(r) } else { r };
        let mut rows = vec![
            row("Version", or(self.text("running"), "Unknown")),
            gone(choice("Check online", looked(Work::Check)), self.shown().is_some()),
            gone(choice("Check USB drive", looked(Work::Look)), self.shown().is_some()),
            if install.is_empty() { faint(row("Install update", "None found")) } else { gone(choice("Install update", install), !self.ready()) },
            if previous.is_empty() { faint(row("Go back", "No earlier version")) } else { gone(choice("Go back", previous), !self.ready()) },
            row("Next power-on", or(self.text("next"), "No change")),
        ];
        if let Some((at, says)) = self.shown().map(Work::row) {
            rows[at] = SettingData { busy: true, ..row(rows[at].label.as_str(), says) };
        }
        rows
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![];
        let mut section = |name: &str, text: &str| {
            lines.push(head(name));
            lines.extend(said(text));
        };
        let next = self.text("next");
        if !next.is_empty() {
            section("Ready", &format!("{next} starts at the next power-on: turn the power off and on when it suits you. If it does not start, this version does."));
        }
        if !self.text("failed").is_empty() {
            section("The last update was not kept", &format!("{}. This version went on in its place.", self.text("failed")));
        }
        if !self.text("blocked").is_empty() {
            section("Not set up for updates yet", self.text("blocked"));
        }
        match at {
            Some(ONLINE) => section("Check online", "Looks for a newer release of Oscairn. Nothing is installed until you say so."),
            Some(DRIVE) => section("Check USB drive", "Looks for a newer signed update (.oupdate) at the top of the USB drives plugged in. Nothing is installed until you say so."),
            Some(INSTALL) => section("Install update", "Puts the update found beside this version, while you go on playing. It starts at the next power-on."),
            Some(PREVIOUS) => section("Go back", "The version before the last update, at the next power-on. It is kept until the next update needs its room."),
            Some(NEXT) => section("Next power-on", "The version that starts the next time the power is turned on."),
            _ => section("Updates", "Your Performances, Sounds, Setlists, samples, recordings and settings are not part of an update, and stay as they are."),
        }
        if !self.error.is_empty() {
            lines.push(head("Not done"));
            lines.extend(failed(&self.error));
        }
        // Why a file on the drive was not taken, when none was.
        if self.nothing == Some(Work::Look) {
            for why in self.state["skipped"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                lines.extend(said(why));
            }
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        if self.doing.is_some() {
            return;
        }
        let previous = self.text("previous").to_string();
        match (at, &self.found) {
            (ONLINE, _) => self.start(Work::Check, c),
            (DRIVE, _) => self.start(Work::Look, c),
            (INSTALL, Some((release, work))) if self.ready() => {
                self.asking = Some(*work);
                c.notice = Some((
                    format!("Install {release}?"),
                    "You can go on playing while it installs. It starts at the next power-on, and if it does not start, this version does. What you made and your settings stay as they are.".into(),
                    vec!["Install".into(), "Cancel".into()],
                ));
            }
            (PREVIOUS, _) if self.ready() && !previous.is_empty() => {
                self.asking = Some(Work::Previous);
                c.notice = Some((
                    format!("Go back to {previous}?"),
                    "It starts at the next power-on, in this version's place. What you made and your settings stay as they are.".into(),
                    vec!["Go back".into(), "Cancel".into()],
                ));
            }
            _ => {}
        }
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        if let (Some(work), Some(0)) = (self.asking.take(), choice) {
            self.start(work, c);
        }
    }
}

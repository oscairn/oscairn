// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Signing keys and About pages (ui/SETTINGS-APP.md K and B; SigningKeysPage.cpp, SigningKeys.h and
//! AboutPage.cpp are the reference). Signing keys lists the keys exports are signed with, by name and fingerprint, and
//! makes one (its name typed on the keyboard; the private half never leaves the device). About says which Oscairn this
//! is, which engine it is connected to and under what license; on a device whose profile says it can
//! (`rolandNextBoot`, the FANTOM-07's; the engine answers `system.rolandNextBoot`), its last row starts Roland's own
//! system at the next power-on, asked first. On a device image, Licenses opens what the image is made of
//! (settings_licenses.rs). Factory reset (`system.reset`, RFC 0038) is below: settings only or everything, asked first
//! and everything asked twice, its second answer held for three seconds; the engine does it at its next start, so a press takes it back.

use crate::client::Error;
use crate::library::fingerprint;
use crate::settings_app::{choice, failed, head, row, said, Ctx, Page, Step as Any};
use crate::settings_licenses::Licenses;
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// keys.list.
    List,
    /// keys.make.
    Make,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub name: String,
    pub id: String,
}

#[derive(Default)]
pub struct Keys {
    keys: Vec<Key>,
    busy: bool,
    listed: bool,
    list_error: String,
    asking: bool,
}

impl Keys {
    fn list(&mut self, c: &mut Ctx) {
        self.busy = true;
        c.ask(Any::Keys(Step::List), "keys.list", json!({}));
    }

    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match (step, result) {
            (Step::List, Ok(r)) => {
                self.busy = false;
                self.listed = true;
                self.list_error.clear();
                self.keys = r["keys"].as_array().into_iter().flatten().map(|k| Key { name: k["name"].as_str().unwrap_or_default().into(), id: k["id"].as_str().unwrap_or_default().into() }).collect();
            }
            (Step::List, Err(e)) => {
                self.busy = false;
                self.listed = true;
                self.list_error = e.message;
            }
            (Step::Make, Ok(_)) => self.list(c),
            // SigningKeys.h `askToMakeKey`: the error is shown instead.
            (Step::Make, Err(e)) => {
                c.notice = Some(("No key made".into(), e.message, vec!["OK".into()]));
                self.list(c);
            }
        }
    }
}

impl Page for Keys {
    fn open(&mut self, c: &mut Ctx) {
        self.asking = false;
        self.list(c);
    }

    fn noun(&self) -> &'static str {
        "Keys"
    }

    fn rows(&self) -> Vec<SettingData> {
        let mut rows: Vec<SettingData> = self.keys.iter().map(|k| row(k.name.as_str(), fingerprint(&k.id))).collect();
        if self.keys.is_empty() {
            rows.push(row("Signing keys", if self.listed { "No keys yet" } else { "Reading..." }));
        }
        let make = choice("Make a signing key", "name");
        rows.push(if self.busy { crate::settings_app::faint(make) } else { make });
        rows
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![];
        if !self.list_error.is_empty() {
            lines.push(head("The keys could not be read"));
            lines.extend(failed(&self.list_error));
        }
        match at.and_then(|a| self.keys.get(a)) {
            Some(k) => {
                lines.push(head(&k.name));
                lines.extend(said(&format!("Fingerprint {}", fingerprint(&k.id))));
            }
            None => {
                lines.push(head("Make a signing key"));
                lines.extend(said("Exports signed with one of these show others they came from you. Each key is shown by its fingerprint."));
                lines.extend(said("A new key's name, which only you see: letters, digits, '.', '-' and '_'. The private key stays on this device."));
            }
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        let make = if self.keys.is_empty() { 1 } else { self.keys.len() };
        if at == make && !self.busy {
            self.asking = true;
            c.prompt = Some(("Name of the new signing key".into(), String::new()));
        }
    }

    fn entered(&mut self, text: &str, c: &mut Ctx) {
        if !std::mem::take(&mut self.asking) {
            return;
        }
        self.busy = true;
        c.ask(Any::Keys(Step::Make), "keys.make", json!({"name": text.trim()}));
    }

    fn not_entered(&mut self, _c: &mut Ctx) {
        self.asking = false;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AboutStep {
    /// packages.preinstalled, for the release the engine is.
    Engine,
    /// system.rolandNextBoot read: whether the engine offers it and whether it is set.
    Roland,
    /// system.rolandNextBoot set or taken back.
    SetRoland(bool),
    /// system.reset read: the reset waiting for the next start.
    Reset,
    /// system.reset set or taken back.
    SetReset,
}

/// The question About has open.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asking {
    Roland,
    Reset,
    Erase,
}

pub struct About {
    release: String,
    commit: String,
    /// The engine's release; none until it is read.
    engine: Option<Result<String, String>>,
    /// The profile says the device can start Roland's system (rolandNextBoot, the FANTOM's): only there is the
    /// engine asked whether it can start next time.
    rolands_system: bool,
    /// Roland's system at the next power-on: none where the engine does not offer it, else whether it is set.
    roland: Option<bool>,
    asking: Option<Asking>,
    /// A change of it is out.
    roland_busy: bool,
    roland_error: String,
    licenses: Licenses,
    /// The factory reset waiting for the next start (`none`, `settings`, `everything`); none until it is read.
    reset: Option<String>,
    reset_busy: bool,
    reset_error: String,
}

/// The first row after the four every Oscairn has: Licenses, where there are any, then Roland's system.
const LICENSES_ROW: usize = 4;

impl About {
    pub fn new() -> About {
        // (CMake gives both, empty when it has none: an empty release is no release.)
        About::with(option_env!("OSCAIRN_RELEASE").filter(|v| !v.is_empty()).unwrap_or(env!("CARGO_PKG_VERSION")), option_env!("OSCAIRN_SOURCE_COMMIT").unwrap_or(""))
    }

    pub fn with(release: &str, commit: &str) -> About {
        About { release: release.into(), commit: commit.into(), engine: None, rolands_system: false, roland: None, asking: None, roland_busy: false, roland_error: String::new(), licenses: Licenses::default(), reset: None, reset_busy: false, reset_error: String::new() }
    }

    /// The profile says the device can start Roland's system (its rolandNextBoot): the engine is asked about it.
    pub fn rolands_system(mut self, yes: bool) -> About {
        self.rolands_system = yes;
        self
    }

    pub fn reply(&mut self, step: AboutStep, result: Result<Value, Error>, _c: &mut Ctx) {
        match step {
            AboutStep::Engine => self.engine = Some(result.map(|r| r["release"].as_str().unwrap_or_default().to_string()).map_err(|e| e.message)),
            AboutStep::Roland => self.roland = result.ok().filter(|r| r["supported"] == true).map(|r| r["set"] == true),
            AboutStep::SetRoland(_) => {
                self.roland_busy = false;
                match result {
                    Ok(r) => {
                        self.roland_error.clear();
                        self.roland = Some(r["set"] == true);
                    }
                    Err(e) => self.roland_error = e.message,
                }
            }
            AboutStep::Reset => self.reset = result.ok().and_then(|r| r["pending"].as_str().map(str::to_string)),
            AboutStep::SetReset => {
                self.reset_busy = false;
                match result {
                    Ok(r) => {
                        self.reset_error.clear();
                        self.reset = r["pending"].as_str().map(str::to_string);
                    }
                    Err(e) => self.reset_error = e.message,
                }
            }
        }
    }

    #[cfg(test)]
    pub fn set_licenses(&mut self, dir: std::path::PathBuf) {
        self.licenses = Licenses::at(dir);
    }

    fn roland_row(&self) -> usize {
        LICENSES_ROW + usize::from(self.licenses.offered())
    }

    fn set_roland(&mut self, set: bool, c: &mut Ctx) {
        self.roland_busy = true;
        c.ask(Any::About(AboutStep::SetRoland(set)), "system.rolandNextBoot", json!({"set": set}));
    }

    fn set_reset(&mut self, set: &str, c: &mut Ctx) {
        self.reset_busy = true;
        c.ask(Any::About(AboutStep::SetReset), "system.reset", json!({"set": set}));
    }

    /// Factory reset's row, the last one.
    fn reset_row(&self) -> usize {
        self.roland_row() + usize::from(self.roland.is_some())
    }

    fn source(&self) -> String {
        if self.commit.is_empty() {
            "Development build".into()
        } else {
            self.commit.chars().take(12).collect()
        }
    }
}

impl Default for About {
    fn default() -> About {
        About::new()
    }
}

impl Page for About {
    fn open(&mut self, c: &mut Ctx) {
        self.engine = None;
        self.asking = None;
        self.licenses.look();
        c.ask(Any::About(AboutStep::Engine), "packages.preinstalled", json!({}));
        c.ask(Any::About(AboutStep::Reset), "system.reset", json!({}));
        if self.rolands_system {
            c.ask(Any::About(AboutStep::Roland), "system.rolandNextBoot", json!({}));
        }
    }

    fn text(&self) -> Option<&[String]> {
        self.licenses.text()
    }

    fn noun(&self) -> &'static str {
        self.licenses.noun().unwrap_or("Settings")
    }

    fn path(&self) -> Vec<String> {
        self.licenses.path()
    }

    fn back(&mut self, c: &mut Ctx) -> bool {
        match self.licenses.back() {
            Some(row) => {
                c.level = Some(Some(row.unwrap_or(LICENSES_ROW)));
                true
            }
            None => false,
        }
    }

    fn rows(&self) -> Vec<SettingData> {
        if let Some(rows) = self.licenses.rows() {
            return rows;
        }
        let engine = match &self.engine {
            None => "Reading...".to_string(),
            Some(Ok(release)) => release.clone(),
            Some(Err(_)) => "Unknown".into(),
        };
        let mut rows = vec![row("Oscairn", self.release.as_str()), row("Source", self.source()), row("Engine", engine), row("License", "AGPL-3.0-or-later")];
        if self.licenses.offered() {
            rows.push(choice("Licenses", "Everything on this device"));
        }
        if let Some(set) = self.roland {
            let r = choice("Roland's system", if set { "Next power-on" } else { "Off" });
            rows.push(if self.roland_busy { crate::settings_app::faint(r) } else { r });
        }
        if let Some(reset) = &self.reset {
            let r = choice("Factory reset", if reset == "none" { "Off" } else { "Next start" });
            rows.push(if self.reset_busy { crate::settings_app::faint(r) } else { r });
        }
        rows
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        if let Some(lines) = self.licenses.info(at) {
            return lines;
        }
        let mut lines = vec![];
        let section = |name: &str, text: String, lines: &mut Vec<InfoLine>| {
            lines.push(head(name));
            lines.extend(said(&text));
        };
        let all = at.is_none();
        if all || at == Some(0) {
            section("Oscairn", format!("Version {}", self.release), &mut lines);
        }
        if all || at == Some(1) {
            let text = if self.commit.is_empty() { "Built from a working copy, not a release's commit.".to_string() } else { format!("https://github.com/oscairn/oscairn/tree/{}", self.commit) };
            section("Source", text, &mut lines);
        }
        if all || at == Some(2) {
            section("Engine", "The audio engine this app is connected to.".into(), &mut lines);
            if let Some(Err(why)) = &self.engine {
                lines.extend(failed(&format!("The engine's version could not be read: {why}")));
            }
        }
        if all || at == Some(3) {
            let more = if self.commit.is_empty() { "; in a development build, LICENSE and CREDITS.md in the source." } else { "." };
            section(
                "License",
                format!("Free software under the GNU Affero General Public License, version 3 or later, with no warranty. Its text and the notices of what is built into Oscairn are in its Licenses folder (on macOS, Oscairn.app/Contents/Resources/Licenses, and on the disk image){more}"),
                &mut lines,
            );
        }
        if self.licenses.offered() && (all || at == Some(LICENSES_ROW)) {
            section("Licenses", "Every program and library on this device, each with its license, and how to get their source code. Press to read them.".into(), &mut lines);
            if !self.licenses.error().is_empty() {
                lines.extend(failed(&format!("The licenses could not be read: {}", self.licenses.error())));
            }
        }
        if let Some(set) = self.roland.filter(|_| all || at == Some(self.roland_row())) {
            let text = match set {
                true => "Roland's own system starts at the next power-on, once; Oscairn again at the one after. Press to take it back.",
                false => "Start Roland's own system at the next power-on, once, instead of Oscairn. Asked first.",
            };
            section("Roland's system", text.into(), &mut lines);
            if !self.roland_error.is_empty() {
                lines.extend(failed(&format!("Not changed: {}", self.roland_error)));
            }
        }
        if let Some(reset) = self.reset.as_ref().filter(|_| all || at == Some(self.reset_row())) {
            let text = match reset.as_str() {
                "settings" => "The settings go back to the factory's the next time Oscairn starts. Press to take it back.",
                "everything" => "Everything of yours is erased the next time Oscairn starts. Press to take it back.",
                _ => "Put the settings back to the factory's, or erase everything, at the next start. Asked first.",
            };
            section("Factory reset", text.into(), &mut lines);
            if !self.reset_error.is_empty() {
                lines.extend(failed(&format!("Not changed: {}", self.reset_error)));
            }
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        if self.licenses.opened() || (self.licenses.offered() && at == LICENSES_ROW) {
            if self.licenses.press(at) {
                c.level = Some(None);
            }
            return;
        }
        if at == self.reset_row() {
            match self.reset.as_deref() {
                _ if self.reset_busy => {}
                None => {}
                Some("none") => {
                    self.asking = Some(Asking::Reset);
                    c.notice = Some((
                        "Factory reset?".into(),
                        "Reset settings keeps your Performances, Sounds, Setlists, samples, recordings, packages and keys. Erase everything removes them too. Either happens the next time Oscairn starts.".into(),
                        vec!["Reset settings".into(), "Erase everything".into(), "Cancel".into()],
                    ));
                }
                Some(_) => self.set_reset("none", c),
            }
            return;
        }
        if at != self.roland_row() || self.roland_busy {
            return;
        }
        match self.roland {
            Some(false) => {
                // Asked first: nothing is written until it is confirmed. No restart is offered (docs/fantom-0.md).
                self.asking = Some(Asking::Roland);
                c.notice = Some(("Start Roland's system next time?".into(), "Roland's system will start at the next power-on. Turn the power off and on to start it.".into(), vec!["Start Roland next time".into(), "Cancel".into()]));
            }
            Some(true) => self.set_roland(false, c),
            None => {}
        }
    }

    fn noticed(&mut self, choice: Option<usize>, c: &mut Ctx) {
        match (self.asking.take(), choice) {
            (Some(Asking::Roland), Some(0)) => self.set_roland(true, c),
            (Some(Asking::Reset), Some(0)) => self.set_reset("settings", c),
            (Some(Asking::Reset), Some(1)) => {
                // Asked again, Cancel first, the answer held (RFC 0038): the same two presses never erase.
                self.asking = Some(Asking::Erase);
                c.notice = Some((
                    "Erase everything?".into(),
                    "Your Performances, Sounds, Setlists, samples, recordings, installed packages and apps, keys and settings are removed the next time Oscairn starts. This cannot be undone after that. Export what you want to keep first. The storage is not securely erased.".into(),
                    vec!["Cancel".into(), "Hold 3 seconds to erase".into()],
                ));
                c.notice_hold = Some(1);
            }
            (Some(Asking::Erase), Some(1)) => self.set_reset("everything", c),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row as its label and value, for the tests to name a shape.
    fn lv(r: SettingData) -> (String, String) {
        (r.label.as_str().to_string(), r.value.as_str().to_string())
    }

    // A reply with the keys field missing or of the wrong shape reads as none without failing (an unhandled field).
    #[test]
    fn keys_reply_missing_or_wrong_field_is_none() {
        for missing in [json!({}), json!({"keys": "none"}), json!({"keys": {"name": "Stage", "id": "x"}})] {
            let mut k = Keys::default();
            let mut c = Ctx::default();
            k.reply(Step::List, Ok(missing), &mut c);
            assert_eq!(lv(k.rows()[0].clone()), ("Signing keys".into(), "No keys yet".into()));
        }
    }

    // A key whose name or id field is missing or not a string is shown with empty strings, not lost (an unhandled field).
    #[test]
    fn key_with_missing_or_wrong_typed_fields_still_counts() {
        let mut k = Keys::default();
        let mut c = Ctx::default();
        k.reply(Step::List, Ok(json!({"keys": [{"name": "OnlyName"}, {"id": "0123456789ab", "key": ""}]})), &mut c);
        let rows = k.rows();
        assert_eq!(rows.len(), 3, "two keys, each still a row, then make");
        assert_eq!(lv(rows[0].clone()), ("OnlyName".into(), "".into()), "an id missing shows an empty fingerprint");
        assert_eq!(lv(rows[1].clone()), ("".into(), "0123 4567 89ab".into()), "a name missing shows an empty name");
    }

    // ---- B: About ----

    // The released source is the build's commit, twelve characters, and a dev build says so (B3).
    #[test]
    fn about_source_is_the_commit_or_a_dev_build() {
        assert_eq!(About::with("0.2.0", "").source(), "Development build");
        assert_eq!(About::with("0.2.0", "0123456789abcdef0123").source(), "0123456789ab");
        assert_eq!(About::with("0.2.0", "short").source(), "short", "a commit shorter than twelve is whole");
    }

    // A reply with the release field missing or not a string reads as an empty release (an unhandled field).
    #[test]
    fn about_reply_missing_or_wrong_release_is_empty() {
        for missing in [json!({}), json!({"release": 3}), json!({"state": "idle"})] {
            let mut a = About::with("0.2.0", "");
            let mut c = Ctx::default();
            a.reply(AboutStep::Engine, Ok(missing), &mut c);
            assert_eq!(lv(a.rows()[2].clone()), ("Engine".into(), "".into()));
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Settings app's Ableton Link page (ui/SETTINGS-APP.md L; RFC 0012 step 3, RFC 0039): a switch per network interface, all
//! off until one is chosen, one for start and stop, and how many others are there. Link has no passwords, which the panel
//! says. Read when the page opens, and once more a moment after a change, when the others have had time to answer.

use crate::client::Error;
use crate::settings_app::{faint, failed, head, row, said, switch, Ctx, Page, Step as Any};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Get,
    Set,
}

/// Others are found and measured in about a second.
const MEET: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Link {
    /// `link.get`'s answer; null until it came.
    state: Value,
    failure: String,
}

impl Link {
    fn interfaces(&self) -> &[Value] {
        self.state["interfaces"].as_array().map_or(&[], Vec::as_slice)
    }

    fn on(&self) -> bool {
        self.interfaces().iter().any(|i| i["chosen"] == true)
    }

    fn name(i: &Value) -> String {
        let name = i["name"].as_str().unwrap_or_default();
        if i["thisComputer"] == true { "This device's own apps".into() } else { name.into() }
    }
}

impl Page for Link {
    fn open(&mut self, c: &mut Ctx) {
        self.failure.clear();
        c.ask(Any::Link(Step::Get), "link.get", json!({}));
    }

    /// The interfaces, then start and stop, then who is there.
    fn rows(&self) -> Vec<SettingData> {
        if self.state["available"] != true {
            return vec![faint(row("Ableton Link", if self.state.is_null() { "..." } else { "Not on this engine" }))];
        }
        let mut rows: Vec<SettingData> = self.interfaces().iter().map(|i| switch(Link::name(i), i["chosen"] == true)).collect();
        rows.push(switch("Share start and stop", self.state["startStopSync"] == true));
        let peers = self.state["peers"].as_u64().unwrap_or(0);
        rows.push(if self.on() { row("Others connected", peers.to_string()) } else { faint(row("Others connected", "Link is off")) });
        rows
    }

    fn info(&self, at: Option<usize>) -> Vec<InfoLine> {
        let mut lines = vec![head("Ableton Link")];
        lines.extend(said("Shares the tempo and the bar with other apps and devices that have Link, on the networks turned on here."));
        lines.push(head("Not protected"));
        lines.extend(said("Link has no password: anyone on that network can change the tempo. Use a network of your own on stage."));
        let there = self.interfaces();
        match at {
            Some(i) if i < there.len() => {
                lines.push(head(&Link::name(&there[i])));
                let address = there[i]["address"].as_str().unwrap_or_default();
                lines.extend(said(if address.is_empty() { "Not connected now: Link starts on it when it is." } else { address }));
            }
            Some(i) if i == there.len() => {
                lines.push(head("Share start and stop"));
                lines.extend(said("Play and Stop here start and stop the others that share them, and theirs this device."));
            }
            Some(_) => {
                lines.push(head("Others connected"));
                lines.extend(said("Press to look again."));
            }
            None => {}
        }
        if !self.failure.is_empty() {
            lines.push(head("Not changed"));
            lines.extend(failed(&self.failure));
        }
        lines
    }

    fn press(&mut self, at: usize, c: &mut Ctx) {
        if self.state["available"] != true {
            return;
        }
        let there = self.interfaces();
        let params = match at.checked_sub(there.len()) {
            None => {
                let names: Vec<&Value> = there.iter().enumerate().filter(|(i, x)| (x["chosen"] == true) != (*i == at)).map(|(_, x)| &x["name"]).collect();
                json!({ "interfaces": names })
            }
            Some(0) => json!({"startStopSync": self.state["startStopSync"] != true}),
            Some(_) => return self.open(c),
        };
        c.ask(Any::Link(Step::Set), "link.set", params);
    }
}

impl Link {
    pub fn reply(&mut self, step: Step, result: Result<Value, Error>, c: &mut Ctx) {
        match result {
            Ok(state) => {
                self.state = state;
                if step == Step::Set {
                    self.failure.clear();
                    if self.on() {
                        c.ask_after(MEET, Any::Link(Step::Get), "link.get", json!({}));
                    }
                }
            }
            Err(e) => {
                self.failure = e.message;
                if self.state.is_null() {
                    self.state = json!({"available": false});
                }
            }
        }
    }
}

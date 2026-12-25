// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ableton Link in the Session (RFC 0012 step 3): the interfaces chosen for it and start/stop sync, kept in the engine's
//! data folder (they are the device's, not a Performance's), and the tempo, Play and Stop passed both ways. Off until an
//! interface is chosen, and on a host whose blocks have no known time (a DAW plugin, a render), which has none of it.

use super::Session;
use crate::json::{self, quote, Value};
use crate::link::{self, Link};
use std::sync::atomic::Ordering::SeqCst;

/// In no backup's list: a restore never opens a port on the network.
const FILE: &str = "link.json";
const MAX_INTERFACES: usize = 16;
const MAX_NAME: usize = 256;

#[derive(Default)]
pub(super) struct State {
    /// The host gives its blocks' times (`open_link`).
    available: bool,
    chosen: Vec<String>,
    sync: bool,
    link: Option<Link>,
    /// The tempo the session and the transport last agreed on.
    tempo: f64,
}

/// The names of `v`, if they are such as can be chosen.
fn names(v: &Value) -> Option<Vec<String>> {
    let Value::Array(items) = v else { return None };
    let mut names = Vec::new();
    for v in items {
        let Value::String(name) = v else { return None };
        if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) || names.contains(name) {
            return None;
        }
        names.push(name.clone());
    }
    (names.len() <= MAX_INTERFACES).then_some(names)
}

/// The settings kept: the interfaces and start/stop sync. Whatever else the file holds is off.
fn saved() -> (Vec<String>, bool) {
    let read = || {
        let file = crate::files::data_home().ok()?.join(FILE);
        if std::fs::metadata(&file).ok()?.len() > 16 * 1024 {
            return None;
        }
        let text = std::fs::read(file).ok()?;
        if json::preflight(&text, 8).is_some() {
            return None;
        }
        let v = json::parse(&text)?;
        Some((names(v.member("interfaces")?)?, matches!(v.member("startStopSync"), Some(Value::Bool(true)))))
    };
    read().unwrap_or_default()
}

impl Session {
    /// The host says when each block is heard (`SessionAudio::set_heard_at`), so Link can be followed: it goes on as it was
    /// left. Once, by the host.
    pub fn open_link(&mut self) {
        self.link.available = true;
        (self.link.chosen, self.link.sync) = saved();
        if let Err(e) = self.apply_link() {
            eprintln!("oscairn: Ableton Link did not start: {e}");
        }
    }

    /// Link on the interfaces chosen (none: off), kept for the next start. `sync`: Play and Stop are shared too.
    pub fn set_link(&mut self, interfaces: Option<&Value>, sync: Option<bool>) -> Result<(), String> {
        if !self.link.available {
            return Err("this host has no Ableton Link".into());
        }
        if let Some(v) = interfaces {
            self.link.chosen = names(v).ok_or("interfaces are up to 16 different names")?;
        }
        self.link.sync = sync.unwrap_or(self.link.sync);
        self.apply_link()?;
        let text = format!("{{\"interfaces\":{},\"startStopSync\":{}}}\n", self.chosen_json(), self.link.sync);
        crate::files::write_atomically(&crate::files::data_home()?.join(FILE), &text)
    }

    fn chosen_json(&self) -> String {
        format!("[{}]", self.link.chosen.iter().map(|n| quote(n)).collect::<Vec<_>>().join(","))
    }

    fn apply_link(&mut self) -> Result<(), String> {
        let l = &mut self.link;
        if l.chosen.is_empty() {
            l.link = None;
        } else if let Some(link) = &l.link {
            link.set_interfaces(l.chosen.clone());
            link.set_sync(l.sync);
        } else {
            let link = Link::new(self.shared.link.clone(), self.shared.tempo.load(SeqCst), l.chosen.clone(), l.sync).map_err(|e| e.to_string())?;
            l.tempo = self.shared.tempo.load(SeqCst);
            l.link = Some(link);
        }
        Ok(())
    }

    /// A Performance's tempo, as it opens: in a Link session with others it plays at theirs. Told to the session here, not at
    /// the next service: one joined meanwhile would be given it as a tempo set here.
    pub(super) fn open_tempo(&mut self, bpm: f64) {
        if self.link.link.as_ref().is_none_or(|l| l.found(bpm)) {
            self.link.tempo = bpm;
            self.shared.tempo.store(bpm, SeqCst);
        }
    }

    /// The transport was started or stopped here.
    pub(super) fn tell_link(&self, playing: bool) {
        if let Some(link) = &self.link.link {
            link.set_playing(playing);
        }
    }

    /// Each service: a tempo set here goes to the session and one set there comes here, and so do its starts and stops.
    pub(super) fn tend_link(&mut self) {
        let Some(link) = &self.link.link else { return };
        let ours = self.shared.tempo.load(SeqCst);
        if ours != self.link.tempo {
            link.set_tempo(ours);
        }
        let theirs = link.tempo();
        if theirs != ours {
            self.shared.tempo.store(theirs, SeqCst);
        }
        self.link.tempo = theirs;
        if let Some(playing) = link.take_heard() {
            super::set_playing(&self.shared, playing);
        }
    }

    /// `link.get`'s answer: the interfaces there are and those chosen that are not (no address), and who is there.
    pub fn link_json(&self) -> String {
        let (l, there) = (&self.link, link::interfaces());
        let row = |name: &str, address: &str, computer: bool| {
            let chosen = l.chosen.iter().any(|n| n == name);
            format!(r#"{{"name":{},"address":{},"thisComputer":{computer},"chosen":{chosen}}}"#, quote(name), quote(address))
        };
        let mut rows: Vec<String> = there.iter().map(|(name, ip)| row(name, &ip.to_string(), ip.is_loopback())).collect();
        rows.extend(l.chosen.iter().filter(|n| there.iter().all(|(name, _)| name != *n)).map(|n| row(n, "", false)));
        format!(
            r#"{{"available":{},"interfaces":[{}],"startStopSync":{},"peers":{}}}"#,
            l.available,
            rows.join(","),
            l.sync,
            l.link.as_ref().map_or(0, Link::peers)
        )
    }
}

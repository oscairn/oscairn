// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn's launcher (RFC 0030 step 2): an app of its own (RFC 0022) that answers `oscairn.home` with the cards Home shows,
//! described and not drawn (docs/rust-ui.md, "The launcher"). The shell starts it from its manifest (ui/launcher/app.json)
//! with its connection to the engine as descriptor OSCAIRN_CONTROL_FD, and draws what it answers.
//!
//! The first card is the open Performance's; the cards the installed apps' manifests describe, which the shell sends with
//! its request, follow in their order. A request that has seen the present cards is held until they change, so the shell
//! hears of a change at once and nothing is sent at rest.

// Its `main` does nothing on Windows, below; the tests run there.
#![cfg_attr(not(unix), allow(dead_code))]

use serde_json::{json, Value};

const HOME: &str = "oscairn.home";
/// The launcher's own card action: the scene `argument` places along from the one playing.
const SCENE: &str = "oscairn.launcher.scene";
/// The most an answer holds (docs/control-protocol.md, "Apps").
const MAX_ANSWER: usize = 16 * 1024;

/// What a request sent is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asked {
    Info,
    Graph,
    Scene,
    Other,
}

#[derive(Default)]
struct Launcher {
    next: u64,
    asked: std::collections::HashMap<u64, Asked>,
    /// The open Performance; None: none is open.
    name: Option<String>,
    unsaved: bool,
    scene: u64,
    scenes: Vec<(u64, String)>,
    /// Both have been read once: before it there is nothing to answer.
    info_known: bool,
    graph_known: bool,
    /// The Performance changed while it was being read: read again as soon as that has come.
    stale: bool,
    /// The engine refused a read (it was busy): read again at the next ping, a second at most.
    refused: bool,
    /// The installed apps' cards, as the shell last sent them.
    apps: Vec<Value>,
    cards: Vec<Value>,
    /// Counts the changes of `cards`, from 1.
    revision: u64,
    /// The shell's request held until the cards are not those it has seen.
    held: Option<(u64, u64)>,
}

impl Launcher {
    fn send(&mut self, out: &mut Vec<Value>, asked: Asked, method: &str, params: Value) {
        self.next += 1;
        self.asked.insert(self.next, asked);
        out.push(json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}));
    }

    fn start(&mut self) -> Vec<Value> {
        let mut out = vec![];
        self.send(&mut out, Asked::Other, "subscribe", json!({"topics": ["graph.changed"]}));
        self.read(&mut out);
        out
    }

    /// The Performance read again, once what is being read has come.
    fn read(&mut self, out: &mut Vec<Value>) {
        self.refused = false;
        self.stale = self.asked.values().any(|a| matches!(a, Asked::Info | Asked::Graph));
        if !self.stale {
            self.send(out, Asked::Info, "performance.info", json!({}));
            self.send(out, Asked::Graph, "graph.get", json!({}));
        }
    }

    /// A message of the engine's; what to send for it.
    fn handle(&mut self, message: &Value) -> Vec<Value> {
        let mut out = vec![];
        let params = &message["params"];
        match message["method"].as_str() {
            Some("apps.ping") => {
                self.send(&mut out, Asked::Other, "apps.pong", json!({"ping": params["ping"]}));
                if self.refused {
                    self.read(&mut out);
                }
            }
            Some("graph.changed") => self.read(&mut out),
            Some("apps.requested") => self.requested(params, &mut out),
            Some(_) => {}
            None => {
                if let Some(asked) = message["id"].as_u64().and_then(|id| self.asked.remove(&id)) {
                    self.answered(asked, message, &mut out);
                }
            }
        }
        self.refresh(&mut out);
        out
    }

    fn requested(&mut self, params: &Value, out: &mut Vec<Value>) {
        let Some(request) = params["request"].as_u64() else { return };
        let argument = params["argument"].as_str().unwrap_or_default();
        match params["action"].as_str() {
            Some(HOME) => {
                let argument: Value = serde_json::from_str(argument).unwrap_or_default();
                self.apps = argument["cards"].as_array().cloned().unwrap_or_default();
                if let Some((older, _)) = self.held.replace((request, argument["seen"].as_u64().unwrap_or(0))) {
                    self.answer(older, "", out);
                }
                // Home shows again: what changes with no graph.changed (saved, edited) is read afresh.
                if self.revision > 0 {
                    self.read(out);
                }
            }
            Some(SCENE) => {
                let at = self.scenes.iter().position(|s| s.0 == self.scene);
                let to = at.zip(argument.parse::<i64>().ok()).and_then(|(at, by)| usize::try_from((at as i64).saturating_add(by)).ok());
                if let Some(&(scene, _)) = to.and_then(|to| self.scenes.get(to)) {
                    self.send(out, Asked::Scene, "scenes.select", json!({"scene": scene}));
                }
                self.answer(request, "done", out);
            }
            _ => self.answer(request, "", out),
        }
    }

    fn answer(&mut self, request: u64, result: &str, out: &mut Vec<Value>) {
        self.send(out, Asked::Other, "apps.answer", json!({"request": request, "result": result}));
    }

    fn answered(&mut self, asked: Asked, message: &Value, out: &mut Vec<Value>) {
        let result = &message["result"];
        match asked {
            // A Performance is loading, say: what is known stays.
            Asked::Info | Asked::Graph if message.get("error").is_some() => self.refused = true,
            Asked::Info => {
                self.name = result["name"].as_str().map(|n| if n.is_empty() { "Untitled".into() } else { n.into() });
                self.unsaved = result["unsaved"] == true;
                self.info_known = true;
            }
            Asked::Graph => {
                self.scene = result["scene"].as_u64().unwrap_or(0);
                let scenes = result["scenes"].as_array().into_iter().flatten();
                self.scenes = scenes.filter_map(|s| Some((s["id"].as_u64()?, s["name"].as_str().unwrap_or_default().into()))).collect();
                self.graph_known = true;
            }
            Asked::Scene => return self.read(out),
            Asked::Other => return,
        }
        if self.stale {
            self.read(out);
        }
    }

    /// The open Performance's card: its name, the scene playing, and the ways to it and its scenes.
    fn performance(&self) -> Option<Value> {
        let name = self.name.as_ref()?;
        let at = self.scenes.iter().position(|s| s.0 == self.scene);
        let mut lines: Vec<&str> = at.map(|at| self.scenes[at].1.as_str()).filter(|s| !s.is_empty()).into_iter().collect();
        if self.unsaved {
            lines.push("Unsaved changes");
        }
        let mut actions = vec![json!({"label": "Play", "action": "oscairn.open", "argument": "oscairn.performance"})];
        if let Some(at) = at.filter(|_| self.scenes.len() > 1) {
            for (label, by, there) in [("Previous scene", "-1", at > 0), ("Next scene", "1", at + 1 < self.scenes.len())] {
                actions.push(json!({"label": label, "action": SCENE, "argument": by, "enabled": there}));
            }
        }
        Some(json!({"title": name, "lines": lines, "actions": actions}))
    }

    /// The cards worked out again, and the request held answered when they are not those it has seen.
    fn refresh(&mut self, out: &mut Vec<Value>) {
        if !self.info_known || !self.graph_known {
            return;
        }
        let cards: Vec<Value> = self.performance().into_iter().chain(self.apps.iter().cloned()).collect();
        if self.revision == 0 || cards != self.cards {
            self.revision += 1;
            self.cards = cards;
        }
        if let Some((request, _)) = self.held.take_if(|held| held.1 != self.revision) {
            let mut cards = self.cards.clone();
            let mut text = json!({"revision": self.revision, "cards": cards}).to_string();
            while text.len() > MAX_ANSWER && cards.pop().is_some() {
                text = json!({"revision": self.revision, "cards": cards}).to_string();
            }
            self.answer(request, &text, out);
        }
    }
}

#[cfg(unix)]
pub fn main() -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};
    let Some(fd) = std::env::var("OSCAIRN_CONTROL_FD").ok().and_then(|fd| fd.parse::<RawFd>().ok()).filter(|&fd| fd > 2) else {
        eprintln!("oscairn-launcher is started by oscairn-ui, which gives it its connection");
        std::process::exit(2);
    };
    // SAFETY: the descriptor the shell started this program with, for it alone (docs/control-protocol.md, "Apps").
    let mut engine: std::os::unix::net::UnixStream = unsafe { OwnedFd::from_raw_fd(fd) }.into();
    let reader = engine.try_clone()?;
    let mut launcher = Launcher::default();
    let mut send = |messages: Vec<Value>| messages.iter().try_for_each(|m| engine.write_all(format!("{m}\n").as_bytes()));
    send(launcher.start())?;
    for line in std::io::BufReader::new(reader).lines() {
        if let Ok(message) = serde_json::from_str(&line?) {
            send(launcher.handle(&message))?;
        }
    }
    Ok(()) // the engine is gone; the shell starts this again when Home next asks
}

// Apps have no connection of their own on Windows yet (docs/control-protocol.md, `apps.connect`): Home there is the shell's.
#[cfg(not(unix))]
pub fn main() {
    let _ = Launcher::default().start();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The launcher with an engine that has answered its first questions with `info` and `graph`.
    fn launcher(info: Value, graph: Value) -> Launcher {
        let mut l = Launcher::default();
        let sent = l.start();
        assert_eq!(methods(&sent), ["subscribe", "performance.info", "graph.get"]);
        reply(&mut l, &sent[1], json!({"result": info}));
        reply(&mut l, &sent[2], json!({"result": graph}));
        l
    }

    fn methods(sent: &[Value]) -> Vec<&str> {
        sent.iter().map(|m| m["method"].as_str().unwrap()).collect()
    }

    fn reply(l: &mut Launcher, to: &Value, mut answer: Value) -> Vec<Value> {
        answer["id"] = to["id"].clone();
        l.handle(&answer)
    }

    fn request(l: &mut Launcher, request: u64, action: &str, argument: &str) -> Vec<Value> {
        l.handle(&json!({"method": "apps.requested", "params": {"request": request, "app": "", "action": action, "argument": argument}}))
    }

    /// The one answer in `sent`, to `request`.
    fn home(sent: &[Value], request: u64) -> Value {
        let answers: Vec<&Value> = sent.iter().filter(|m| m["method"] == "apps.answer").collect();
        assert_eq!(answers.len(), 1, "{sent:?}");
        assert_eq!(answers[0]["params"]["request"], request);
        serde_json::from_str(answers[0]["params"]["result"].as_str().unwrap()).unwrap()
    }

    fn graph(scene: u64) -> Value {
        json!({"scene": scene, "scenes": [{"id": 4, "name": "Verse"}, {"id": 9, "name": "Chorus"}]})
    }

    #[test]
    fn the_open_performance_leads_and_the_apps_cards_follow() {
        let mut l = launcher(json!({"name": "Dusk Choir", "unsaved": true}), graph(4));
        let answer = home(&request(&mut l, 1, HOME, r#"{"seen": 0, "cards": [{"app": "com.a", "title": "Takes"}]}"#), 1);
        let card = &answer["cards"][0];
        assert_eq!((&card["title"], &card["lines"]), (&json!("Dusk Choir"), &json!(["Verse", "Unsaved changes"])));
        let actions: Vec<(&str, bool)> = card["actions"].as_array().unwrap().iter().map(|a| (a["label"].as_str().unwrap(), a["enabled"] != false)).collect();
        assert_eq!(actions, [("Play", true), ("Previous scene", false), ("Next scene", true)]);
        assert_eq!(answer["cards"][1], json!({"app": "com.a", "title": "Takes"}));
    }

    #[test]
    fn a_request_that_has_seen_the_cards_is_held_until_they_change() {
        let mut l = launcher(json!({"name": "Dusk Choir"}), graph(4));
        let seen = home(&request(&mut l, 1, HOME, "{}"), 1)["revision"].as_u64().unwrap();
        let again = json!({"seen": seen}).to_string();
        let first: Vec<Value> = l.asked.keys().map(|id| json!({"id": id})).collect();
        for r in &first {
            reply(&mut l, r, json!({"error": {}})); // the reads of the first request, refused: nothing is known to have changed
        }
        let sent = request(&mut l, 2, HOME, &again);
        assert_eq!(methods(&sent), ["performance.info", "graph.get"], "nothing new: held, and read again");
        assert_eq!(methods(&sent), ["performance.info", "graph.get"]);
        assert!(reply(&mut l, &sent[0], json!({"result": {"name": "Dusk Choir"}})).is_empty(), "the same: still held");
        let answer = home(&reply(&mut l, &sent[1], json!({"result": graph(9)})), 2);
        assert_eq!(answer["cards"][0]["lines"], json!(["Chorus"]));
        assert_ne!(answer["revision"], seen);
        // A newer request takes the held one's place, which is canceled.
        let again = json!({"seen": answer["revision"]}).to_string();
        request(&mut l, 3, HOME, &again);
        let sent = request(&mut l, 4, HOME, &again);
        assert_eq!((methods(&sent), &sent[0]["params"]), (vec!["apps.answer"], &json!({"request": 3, "result": ""})), "its reads are still out");
    }

    #[test]
    fn a_scene_is_chosen_within_the_performances() {
        let mut l = launcher(json!({"name": "Dusk Choir"}), graph(4));
        let sent = request(&mut l, 1, SCENE, "1");
        assert_eq!((methods(&sent), &sent[0]["params"]), (vec!["scenes.select", "apps.answer"], &json!({"scene": 9})));
        assert_eq!(methods(&reply(&mut l, &sent[0], json!({"result": {"accepted": true}}))), ["performance.info", "graph.get"], "and read again");
        for beyond in ["-1", "2", "-9223372036854775808", "9223372036854775807", "", "x"] {
            assert_eq!(methods(&request(&mut l, 2, SCENE, beyond)), ["apps.answer"], "{beyond}");
        }
    }

    #[test]
    fn a_busy_engine_is_asked_again_at_the_next_ping_and_a_change_meanwhile_once() {
        let mut l = Launcher::default();
        let sent = l.start();
        assert!(request(&mut l, 1, HOME, "{}").is_empty(), "nothing is known yet: held");
        reply(&mut l, &sent[1], json!({"error": {"code": -32009, "message": "busy"}}));
        assert!(reply(&mut l, &sent[2], json!({"result": graph(4)})).is_empty(), "not asked at once, nor answered half read");
        let sent = l.handle(&json!({"method": "apps.ping", "params": {"ping": 7}}));
        assert_eq!((methods(&sent), &sent[0]["params"]), (vec!["apps.pong", "performance.info", "graph.get"], &json!({"ping": 7})));
        assert!(l.handle(&json!({"method": "graph.changed"})).is_empty() && l.handle(&json!({"method": "graph.changed"})).is_empty(), "one read at a time");
        let first = reply(&mut l, &sent[1], json!({"result": {"name": ""}}));
        assert_eq!(home(&first, 1)["cards"][0]["title"], "Untitled");
        assert_eq!(methods(&reply(&mut l, &sent[2], json!({"result": graph(4)}))), ["performance.info", "graph.get"], "read again once for both");
        assert_eq!(methods(&l.handle(&json!({"method": "apps.ping", "params": {"ping": 8}}))), ["apps.pong"]);
    }

    #[test]
    fn hostile_messages_and_too_many_cards_do_no_harm() {
        let mut l = launcher(json!({"name": 5, "unsaved": "yes"}), json!({"scene": -1, "scenes": [1, {"id": "x"}, null]}));
        for m in [json!(null), json!([]), json!({"id": 99}), json!({"method": 4}), json!({"method": "apps.requested"}), json!({"method": "apps.requested", "params": {"request": 1}})] {
            l.handle(&m);
        }
        assert_eq!(home(&request(&mut l, 2, HOME, "not json"), 2)["cards"], json!([]), "no Performance open: no card");
        let many: Vec<Value> = (0..40).map(|i| json!({"title": format!("{i}{}", "x".repeat(1000))})).collect();
        let sent = request(&mut l, 3, HOME, &json!({"cards": many}).to_string());
        assert!(sent[0]["params"]["result"].as_str().unwrap().len() <= MAX_ANSWER);
        assert!(home(&sent, 3)["cards"].as_array().unwrap().len() > 10);
    }
}

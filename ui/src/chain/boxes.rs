// SPDX-License-Identifier: AGPL-3.0-or-later
//! The chain screen's boxes together (RFC 0011): groups, the pedal view, and a box or a group moved to another part, copied
//! into several, or shared on a bus.
//!
//! A group is one row of its chain; a press opens it: its boxes, its knobs (each one of the part's controls, the dial
//! changes it with `controls.set`), Add knob (a plugin in it, then a parameter: `parts.groupKnob`), and what can be done to
//! the whole. "Group..." among a plugin's actions asks which box the group ends with (`parts.group`). In a chain a group
//! moves whole, and a box moved past one passes all of it; at the group's end a box moves out of it.
//!
//! The pedal view (the bar's "Pedals") lists the whole chain as pedals: a group is one, a split's plugins one each, with
//! their bypass switch and the footswitch or button that stomps them. A press stomps (`graph.enable`, one commit). The
//! footswitch is chosen from "Footswitch..." (`assignments.controls`, then `assignments.set` with the kind `bypass`),
//! beside what else that switch plays in this Performance.
//!
//! Move, copy and share choose first and say in the panel what will change; Apply sends the one request, which the engine
//! commits as one step to undo.

use super::*;

/// What is stomped, moved, copied or shared: a plugin, or a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Boxes {
    Node(u64),
    Group(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    Move,
    Copy,
    Share,
}

impl How {
    fn verb(self) -> &'static str {
        match self {
            How::Move => "Move",
            How::Copy => "Copy",
            How::Share => "Share",
        }
    }
}

/// A plugin's parameters by id and name, or why there are none to list.
pub(super) type Listed = Result<Vec<(u64, String)>, String>;

/// How a part feeds a shared effect's bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feed {
    No,
    Send,
    Output,
}

/// A send's level when it is made: -6 dB, as everywhere a send starts.
const SEND: f64 = 0.5;

/// CLAP's flags of a parameter no knob is for.
const HIDDEN_OR_READ_ONLY: u64 = 1 << 2 | 1 << 3;

/// What the transfer page has chosen so far.
#[derive(Debug, Default)]
pub(super) struct Transfer {
    /// The parts moved or copied to.
    to: Vec<u64>,
    /// The bus shared on; none: a new one.
    bus: Option<u64>,
    feeds: Vec<(u64, Feed)>,
}

/// A footswitch or an assignable button, and what the Performance has it play.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Switch {
    id: String,
    /// What it does on its own (sustain).
    function: String,
    targets: Vec<Value>,
    passes: bool,
}

impl Switch {
    fn read(c: &Value) -> Option<Switch> {
        let id = c["control"].as_str().filter(|id| id.starts_with("footswitch:") || id.starts_with("button:"))?;
        let mut targets = Vec::new();
        if c["layer"] == "override" {
            targets.push(c["target"].clone());
            targets.extend(c["also"].as_array().into_iter().flatten().cloned());
        }
        Some(Switch { id: id.into(), function: c["function"].as_str().unwrap_or_default().into(), targets, passes: c["passes"].as_bool().unwrap_or(false) })
    }

    fn stomps(&self, nodes: &[u64]) -> bool {
        self.targets.iter().any(|t| is_stomp(t, nodes))
    }
}

fn is_stomp(target: &Value, nodes: &[u64]) -> bool {
    target["kind"] == "bypass" && target["node"].as_u64().is_some_and(|n| nodes.contains(&n))
}

fn row(label: impl Into<slint::SharedString>, value: impl Into<slint::SharedString>, kind: i32) -> SettingData {
    SettingData { label: label.into(), value: value.into(), kind, ..Default::default() }
}

fn percent(v: f64) -> i64 {
    (v * 100.).round() as i64
}

impl Screen {
    pub(super) fn groups(&self) -> impl Iterator<Item = &Value> {
        self.part().and_then(|p| p["groups"].as_array()).into_iter().flatten()
    }

    fn group(&self, id: u64) -> Option<&Value> {
        self.groups().find(|g| g["id"].as_u64() == Some(id))
    }

    pub(super) fn group_name(&self, id: u64) -> String {
        self.group(id).and_then(|g| g["name"].as_str()).filter(|n| !n.is_empty()).unwrap_or("Group").to_string()
    }

    /// The chain a group is in, and its first and last place there.
    pub(super) fn group_run(&self, id: u64) -> Option<(Place, usize, usize)> {
        let entries = Self::entries_of(&self.group(id)?["entries"]);
        let first = *entries.first()?;
        let splits = self.part()?["splits"].as_array().into_iter().flatten().filter_map(|s| s["id"].as_u64());
        let places = std::iter::once(Place::Part).chain(splits.flat_map(|s| (0..self.lane_count(s)).map(move |k| Place::Lane(s, k))));
        places.into_iter().find_map(|p| {
            let chain = self.entries_at(p);
            let at = chain.iter().position(|e| *e == first)?;
            (at + entries.len() <= chain.len()).then_some((p, at, at + entries.len() - 1))
        })
    }

    /// The group that holds the entry at `i` of a chain: its id, first and last place.
    pub(super) fn group_at(&self, place: Place, i: usize) -> Option<(u64, usize, usize)> {
        self.groups().filter_map(|g| g["id"].as_u64()).find_map(|id| self.group_run(id).filter(|r| r.0 == place && (r.1..=r.2).contains(&i)).map(|r| (id, r.1, r.2)))
    }

    /// The page the entry at `i` of a chain is listed on: its group's, else the chain's.
    pub(super) fn page_of(&self, place: Place, i: usize) -> Mode {
        self.group_at(place, i).map_or(place.page(), |g| Mode::Group(g.0))
    }

    /// The page an insert row before the entry at `i` is on: a group's only between two of its boxes.
    pub(super) fn insert_page(&self, place: Place, i: usize) -> Mode {
        match i.checked_sub(1).and_then(|b| self.group_at(place, b)) {
            Some(g) if i <= g.2 => Mode::Group(g.0),
            _ => place.page(),
        }
    }

    /// The page the actions on these boxes are on.
    pub(super) fn acts_on(&self, boxes: Boxes) -> Mode {
        match boxes {
            Boxes::Group(g) => Mode::Group(g),
            Boxes::Node(n) => self.place_of(n).map_or(Mode::List, |(p, i)| Mode::Actions(p, i)),
        }
    }

    /// The boxes the page acts on, when it does on any.
    fn boxes(&self) -> Option<Boxes> {
        match self.mode {
            Mode::Group(g) => Some(Boxes::Group(g)),
            Mode::Actions(p, i) => match self.entries_at(p).get(i) {
                Some(Entry::Node(n)) => Some(Boxes::Node(*n)),
                _ => None,
            },
            Mode::Switches(b) | Mode::Transfer(b, _) => Some(b),
            _ => None,
        }
    }

    pub(super) fn boxes_gone(&self, boxes: Boxes) -> bool {
        match boxes {
            Boxes::Node(n) => self.place_of(n).is_none(),
            Boxes::Group(g) => self.group_run(g).is_none(),
        }
    }

    pub(super) fn boxes_name(&self, boxes: Boxes) -> String {
        match boxes {
            Boxes::Node(n) => self.name_of(n),
            Boxes::Group(g) => self.group_name(g),
        }
    }

    fn boxes_nodes(&self, boxes: Boxes) -> Vec<u64> {
        match boxes {
            Boxes::Node(n) => vec![n],
            Boxes::Group(g) => {
                let mut out = Vec::new();
                if let Some(g) = self.group(g) {
                    self.nodes_in(&g["entries"], 0, &mut out);
                }
                out
            }
        }
    }

    fn on(&self, node: u64) -> bool {
        self.node(node).is_some_and(|n| n["enabled"] != false)
    }

    /// Whether any of them is on: a group's light, and whether a stomp turns it off.
    fn lit(&self, boxes: Boxes) -> bool {
        self.boxes_nodes(boxes).iter().any(|n| self.on(*n))
    }

    /// The boxes switched together, off when any is on: one commit, so one step to undo.
    pub(super) fn stomp(&mut self, boxes: Boxes) {
        let on = !self.lit(boxes);
        self.say("");
        let switched: Vec<u64> = self.boxes_nodes(boxes).into_iter().filter(|n| self.on(*n) != on).collect();
        for n in switched {
            self.out.push((Request::Edit, "graph.enable", json!({"node": n, "enabled": on})));
        }
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    /// A group's row in its chain.
    pub(super) fn group_row(&self, id: u64, first: usize, last: usize) -> SettingData {
        let nodes = self.boxes_nodes(Boxes::Group(id));
        let (off, count) = (!self.lit(Boxes::Group(id)), last - first + 1);
        let value = format!("Group of {count}{} ›", if off { " (off)" } else { "" });
        let number = if count == 1 { format!("{}", first + 1) } else { format!("{}–{}", first + 1, last + 1) };
        SettingData { off, failed: nodes.iter().any(|n| self.failed(*n)), ..row(format!("{number}. {}", self.group_name(id)), value, 2) }
    }

    /// How many places the boxes `first` to `last` of a chain move to pass what is next to them: a group whole, unless they are in it.
    pub(super) fn neighbor(&self, place: Place, first: usize, last: usize, later: bool) -> Option<usize> {
        let next = if later { last + 1 } else { first.checked_sub(1)? };
        if next >= self.entries_at(place).len() {
            return None;
        }
        Some(self.group_at(place, next).filter(|g| !(g.1..=g.2).contains(&first)).map_or(1, |g| g.2 - g.1 + 1))
    }

    /// The boxes `first` to `last` one box earlier or later (`parts.move`): where they begin then.
    pub(super) fn shift(&mut self, place: Place, first: usize, last: usize, later: bool) -> usize {
        let Some(by) = self.neighbor(place, first, last, later) else { return first };
        let to = if later { first + by } else { first - by };
        let mut params = json!({"part": self.id, "from": first, "to": to});
        if last > first {
            params["count"] = json!(last - first + 1);
        }
        self.edit("parts.move", place.of(params));
        to
    }

    /// The rows moving a box or a group along its chain; out of its group at the group's ends.
    pub(super) fn move_rows(&self, place: Place, first: usize, last: usize) -> Vec<(Row, SettingData)> {
        let around = self.group_at(place, first).filter(|g| first == last && !matches!(self.mode, Mode::Group(_)) && g.2 > g.1);
        let mut rows = Vec::new();
        for (r, label, later) in [(Row::Earlier, "Move earlier", false), (Row::Later, "Move later", true)] {
            if self.neighbor(place, first, last, later).is_some() {
                let out = around.is_some_and(|g| if later { g.2 == last } else { g.1 == first });
                rows.push((r, row(label, if out { "out of the group" } else { "" }, 2)));
            }
        }
        rows
    }

    /// The rows for what goes beyond the chain: the footswitch, and to other parts.
    pub(super) fn boxes_rows(&self, boxes: Boxes) -> Vec<(Row, SettingData)> {
        let mut rows = vec![(Row::Footswitch, row("Footswitch...", "›", 2))];
        if let Boxes::Group(g) = boxes {
            if self.group(g).is_some_and(|g| Self::entries_of(&g["entries"]).iter().any(|e| matches!(e, Entry::Split(_)))) {
                rows.push((Row::Nothing, row("Move, copy or share", "not with a split in the group", 4)));
                return rows;
            }
        }
        rows.push((Row::Send(How::Move), row("Move to a part...", "›", 2)));
        rows.push((Row::Send(How::Copy), row("Copy to parts...", "›", 2)));
        if self.boxes_nodes(boxes).iter().all(|n| self.node(*n).is_some_and(|n| role_of(n) == "Effect")) {
            rows.push((Row::Send(How::Share), row("Share on a bus...", "›", 2)));
        }
        rows
    }

    pub(super) fn group_rows(&self, id: u64) -> Vec<(Row, SettingData)> {
        let Some((place, first, last)) = self.group_run(id) else { return vec![] };
        let entries = self.entries_at(place);
        let mut rows = Vec::new();
        for (i, e) in entries.iter().enumerate().take(last + 1).skip(first) {
            if i > first {
                rows.push((Row::Insert(i), row("+ Insert plugin here", "", 2)));
            }
            rows.push(self.entry_row(place, i, *e));
        }
        for c in self.group(id).and_then(|g| g["knobs"].as_array()).into_iter().flatten().filter_map(Value::as_u64) {
            if let Some(control) = self.control(c) {
                rows.push((Row::Knob(c), row(control["name"].as_str().unwrap_or_default(), format!("{}%", percent(control["value"].as_f64().unwrap_or(0.))), 0)));
            }
        }
        rows.push((Row::AddKnob, row("Add knob...", "›", 2)));
        rows.push((Row::Power, row(if self.lit(Boxes::Group(id)) { "Turn off" } else { "Turn on" }, "all of it", 2)));
        rows.extend(self.move_rows(place, first, last));
        rows.extend(self.boxes_rows(Boxes::Group(id)));
        rows.push((Row::Rename, row("Rename...", "›", 2)));
        rows.push((Row::Ungroup, row("Ungroup", "its boxes stay", 2)));
        rows
    }

    fn control(&self, id: u64) -> Option<&Value> {
        self.graph["controls"].as_array().and_then(|c| c.iter().find(|c| c["id"].as_u64() == Some(id)))
    }

    /// A group's knob turned: live, as the Controls screen sets it.
    pub(super) fn turn_knob(&mut self, id: u64, by: i64) {
        let Some(was) = self.control(id).and_then(|c| c["value"].as_f64()) else { return };
        let now = stepped(was, by, 0.01, 0.);
        if now == was {
            return;
        }
        if let Some(c) = self.graph["controls"].as_array_mut().and_then(|c| c.iter_mut().find(|c| c["id"].as_u64() == Some(id))) {
            c["value"] = json!(now);
        }
        self.out.push((Request::Edit, "controls.set", json!({"control": id, "value": now})));
    }

    /// The boxes a new group can end with: from the plugin on, up to a group.
    pub(super) fn grouping_rows(&self, node: u64) -> Vec<(Row, SettingData)> {
        let Some((place, first)) = self.place_of(node) else { return vec![] };
        let entries = self.entries_at(place);
        (first..entries.len())
            .take_while(|i| self.group_at(place, *i).is_none())
            .map(|i| {
                let name = self.entry_name(entries[i]);
                (Row::GroupTo(i), if i == first { row(format!("Only {name}"), "", 2) } else { row(format!("To {}. {name}", i + 1), format!("{} boxes", i - first + 1), 2) })
            })
            .collect()
    }

    fn entry_name(&self, e: Entry) -> String {
        match e {
            Entry::Node(n) => self.name_of(n),
            Entry::Split(_) => "Split".into(),
        }
    }

    /// `parts.group` from the plugin to the entry at `last`, named after its first and last box.
    pub(super) fn make_group(&mut self, node: u64, last: usize) {
        let Some((place, first)) = self.place_of(node) else { return };
        let entries = self.entries_at(place);
        let Some(end) = entries.get(last) else { return };
        let name = if last == first { self.name_of(node) } else { format!("{} to {}", self.name_of(node), self.entry_name(*end)) };
        self.edit("parts.group", place.of(json!({"part": self.id, "from": first, "to": last, "name": name})));
        self.mode = place.page();
        self.b.reset_cursor();
    }

    /// Add knob: the group's plugins, or the parameters of the one chosen.
    pub(super) fn knob_rows(&self, group: u64, node: Option<u64>) -> Vec<(Row, SettingData)> {
        match (node, &self.params) {
            (None, _) => self.boxes_nodes(Boxes::Group(group)).into_iter().map(|n| (Row::KnobOf(n), self.boxed(self.name_of(n), n))).collect(),
            (Some(node), Some((of, list))) if *of == node => match list {
                Ok(list) if list.is_empty() => vec![(Row::Nothing, row("It has no parameters", "", 4))],
                Ok(list) => list.iter().map(|(id, name)| (Row::KnobParam(*id), row(name.as_str(), "", 2))).collect(),
                Err(e) => vec![(Row::Nothing, row(e.as_str(), "", 4))],
            },
            _ => vec![(Row::Nothing, row("Reading its parameters...", "", 4))],
        }
    }

    pub(super) fn listed(&mut self, node: u64, result: Result<Value, crate::client::Error>) {
        let list = |r: Value| r["parameters"].as_array().into_iter().flatten().filter(|p| p["flags"].as_u64().unwrap_or(0) & HIDDEN_OR_READ_ONLY == 0).filter_map(|p| Some((p["id"].as_u64()?, p["name"].as_str()?.to_string()))).collect();
        self.params = Some((node, result.map(list).map_err(|e| crate::client::refusal(&e))));
        self.show();
    }

    /// The whole chain as pedals, in order.
    fn pedals(&self) -> Vec<Boxes> {
        let mut out = Vec::new();
        self.pedals_of(Place::Part, 0, &mut out);
        out
    }

    fn pedals_of(&self, place: Place, depth: usize, out: &mut Vec<Boxes>) {
        for (i, e) in self.entries_at(place).into_iter().enumerate() {
            match (self.group_at(place, i), e) {
                (Some(g), _) if g.1 == i => out.push(Boxes::Group(g.0)),
                (Some(_), _) => {}
                (None, Entry::Node(n)) => out.push(Boxes::Node(n)),
                (None, Entry::Split(s)) if depth < 8 => (0..self.lane_count(s)).for_each(|k| self.pedals_of(Place::Lane(s, k), depth + 1, out)),
                (None, Entry::Split(_)) => {}
            }
        }
    }

    pub(super) fn pedal_rows(&self) -> Vec<(Row, SettingData)> {
        let pedals = self.pedals();
        if pedals.is_empty() {
            return vec![(Row::Nothing, row("No plugins to switch", "", 4))];
        }
        pedals
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let (nodes, on) = (self.boxes_nodes(b), self.lit(b));
                let by: Vec<String> = self.switches.iter().filter(|s| s.stomps(&nodes)).map(|s| crate::play_controls::control_name(&s.id)).collect();
                let state = if on { "On" } else { "Bypassed" };
                let value = if by.is_empty() { state.to_string() } else { format!("{} · {state}", by.join(", ")) };
                let role = match b {
                    Boxes::Node(n) => self.node(n).map_or(0, |n| role_color(role_of(n))),
                    Boxes::Group(_) => 0,
                };
                let failed = nodes.iter().any(|n| self.failed(*n));
                (Row::Pedal(b), SettingData { switch: true, on, off: !on, role, failed, ..row(format!("{}. {}", i + 1, self.boxes_name(b)), value, 1) })
            })
            .collect()
    }

    /// The bar's own action: the pedal view, and back to the chain.
    pub fn bar_tools(&self) -> Vec<crate::topbar::Tool> {
        vec![crate::topbar::Tool { on: self.mode == Mode::Pedals, ..crate::topbar::Tool::new("Pedals") }]
    }

    pub fn tool(&mut self) {
        self.mode = if self.mode == Mode::Pedals { Mode::List } else { Mode::Pedals };
        if self.mode == Mode::Pedals {
            self.ask_switches();
        }
        self.say("");
        self.b.reset_cursor();
        self.show();
    }

    pub(super) fn ask_switches(&mut self) {
        self.out.push((Request::Switches, "assignments.controls", json!({})));
    }

    pub(super) fn switches(&mut self, r: &Value) {
        self.switches = r["controls"].as_array().into_iter().flatten().filter_map(Switch::read).collect();
        self.show();
    }

    pub(super) fn switch_rows(&self, boxes: Boxes) -> Vec<(Row, SettingData)> {
        if self.switches.is_empty() {
            return vec![(Row::Nothing, row("No footswitch or assignable button", "", 4))];
        }
        let nodes = self.boxes_nodes(boxes);
        let mut rows = vec![(Row::NoSwitch, row("None", if self.switches.iter().any(|s| s.stomps(&nodes)) { "" } else { "✓" }, 2))];
        rows.extend(self.switches.iter().enumerate().map(|(i, s)| {
            let others = s.targets.iter().filter(|t| !is_stomp(t, &nodes) && self.target_there(t)).count();
            let value = match (s.stomps(&nodes), others) {
                (true, _) => "✓".to_string(),
                (false, 0) if s.targets.is_empty() && !s.function.is_empty() => format!("in place of {}", s.function),
                (false, 0) => String::new(),
                (false, n) => format!("with {n} more"),
            };
            (Row::Stomper(i), row(crate::play_controls::control_name(&s.id), value, 2))
        }));
        rows
    }

    /// Whether a switch's target is still here: one on a plugin that is gone would be refused.
    fn target_there(&self, target: &Value) -> bool {
        target["node"].as_u64().is_none_or(|n| n == 0 || self.node(n).is_some())
    }

    /// The boxes stomped by the switch at `to`, and by no other: each switch that changes is written again, with what else
    /// it plays. Assignments need no commit.
    /// shortcut: a switch playing several targets is several requests, so an engine tick between them makes several undo
    /// steps; one request for the whole list when that is noticed.
    pub(super) fn choose_switch(&mut self, boxes: Boxes, to: Option<usize>) {
        let nodes = self.boxes_nodes(boxes);
        self.say("");
        for (i, s) in self.switches.iter().enumerate() {
            let had = s.stomps(&nodes);
            if !had && to != Some(i) {
                continue;
            }
            let mut targets: Vec<Value> = s.targets.iter().filter(|t| !is_stomp(t, &nodes) && self.target_there(t)).cloned().collect();
            if to == Some(i) {
                targets.extend(nodes.iter().map(|n| json!({"kind": "bypass", "node": n})));
            }
            if targets.is_empty() {
                self.out.push((Request::Edit, "assignments.set", json!({"control": s.id, "kind": "none"})));
            }
            for (k, t) in targets.iter().enumerate() {
                let mut p = json!({"control": s.id, "kind": t["kind"]});
                match t["kind"].as_str() {
                    Some("parameter") => (p["node"], p["param"]) = (t["node"].clone(), t["param"].clone()),
                    Some("bypass") => p["node"] = t["node"].clone(),
                    Some("sendLevel") => (p["id"], p["bus"]) = (t["id"].clone(), t["bus"].clone()),
                    Some("panic" | "transport") => {}
                    _ => p["id"] = t["id"].clone(),
                }
                if k > 0 {
                    p["stack"] = json!(true);
                } else if s.passes {
                    p["passes"] = json!(true);
                }
                self.out.push((Request::Edit, "assignments.set", p));
            }
        }
        self.ask_switches();
        self.mode = self.acts_on(boxes);
        self.b.reset_cursor();
    }

    fn parts(&self) -> impl Iterator<Item = &Value> {
        self.graph["parts"].as_array().into_iter().flatten()
    }

    fn part_name(&self, id: u64) -> String {
        self.parts().find(|p| p["id"].as_u64() == Some(id)).and_then(|p| p["name"].as_str()).unwrap_or("a part").to_string()
    }

    fn buses(&self) -> Vec<u64> {
        self.parts().filter(|p| p["input"]["kind"] == "bus" && p["id"].as_u64() != Some(self.id)).filter_map(|p| p["id"].as_u64()).collect()
    }

    pub(super) fn begin_transfer(&mut self, how: How) {
        let Some(boxes) = self.boxes() else { return };
        // The part it leaves plays through the bus at first, as it played through the effect.
        self.transfer = Transfer { feeds: vec![(self.id, Feed::Output)], ..Transfer::default() };
        self.mode = Mode::Transfer(boxes, how);
        self.b.reset_cursor();
    }

    fn feed(&self, part: u64) -> Feed {
        self.transfer.feeds.iter().find(|f| f.0 == part).map_or(Feed::No, |f| f.1)
    }

    pub(super) fn transfer_rows(&self, how: How) -> Vec<(Row, SettingData)> {
        let ids: Vec<u64> = self.parts().filter_map(|p| p["id"].as_u64()).collect();
        let t = &self.transfer;
        let mut rows: Vec<(Row, SettingData)> = match how {
            How::Move => ids.into_iter().filter(|p| *p != self.id).map(|p| (Row::To(p), row(self.part_name(p), if t.to.contains(&p) { "✓" } else { "" }, 2))).collect(),
            How::Copy => ids
                .into_iter()
                .map(|p| {
                    let on = t.to.contains(&p);
                    (Row::To(p), SettingData { switch: true, on, ..row(self.part_name(p), if on { "A copy" } else { "" }, 1) })
                })
                .collect(),
            How::Share => {
                let bus = t.bus.map_or("New bus".into(), |b| self.part_name(b));
                let feeds = ids.into_iter().filter(|p| Some(*p) != t.bus).map(|p| {
                    let value = match self.feed(p) {
                        Feed::No if self.feeds_already(p) => "As it is",
                        Feed::No => "Not fed",
                        Feed::Send => "Send",
                        Feed::Output => "Output",
                    };
                    (Row::Feeds(p), row(format!("From {}", self.part_name(p)), value, 0))
                });
                std::iter::once((Row::Bus, row("Bus", bus, 0))).chain(feeds).collect()
            }
        };
        let ready = match how {
            How::Share => t.feeds.iter().any(|f| f.1 != Feed::No),
            _ => !t.to.is_empty(),
        };
        rows.push(match (ready, rows.is_empty()) {
            (true, _) => (Row::Apply, row("Apply", how.verb(), 2)),
            (false, true) => (Row::Nothing, row("There is no other part", "", 4)),
            (false, false) => (Row::Nothing, row("Apply", if how == How::Share { "choose what feeds it" } else { "choose a part" }, 4)),
        });
        rows
    }

    /// Whether a part sends to, or plays through, the bus chosen.
    fn feeds_already(&self, part: u64) -> bool {
        let Some(bus) = self.transfer.bus else { return false };
        self.parts().find(|p| p["id"].as_u64() == Some(part)).is_some_and(|p| p["bus"].as_u64() == Some(bus) || p["sends"].as_array().is_some_and(|s| s.iter().any(|s| s["bus"].as_u64() == Some(bus))))
    }

    pub(super) fn dial_transfer(&mut self, row: Row, by: i64) {
        match row {
            Row::Bus => {
                let mut list = vec![None];
                list.extend(self.buses().into_iter().map(Some));
                let at = list.iter().position(|b| *b == self.transfer.bus).unwrap_or(0) as i64;
                self.transfer.bus = list[(at + by).clamp(0, list.len() as i64 - 1) as usize];
                // A bus does not feed itself.
                let bus = self.transfer.bus;
                self.transfer.feeds.retain(|f| Some(f.0) != bus);
            }
            Row::Feeds(p) => {
                const FEEDS: [Feed; 3] = [Feed::No, Feed::Send, Feed::Output];
                let at = FEEDS.iter().position(|f| *f == self.feed(p)).unwrap_or(0) as i64;
                self.transfer.feeds.retain(|f| f.0 != p);
                self.transfer.feeds.push((p, FEEDS[(at + by).clamp(0, 2) as usize]));
            }
            _ => {}
        }
    }

    pub(super) fn choose_part(&mut self, how: How, part: u64) {
        let had = self.transfer.to.contains(&part);
        match how {
            How::Copy if had => self.transfer.to.retain(|p| *p != part),
            How::Copy => self.transfer.to.push(part),
            _ => self.transfer.to = vec![part],
        }
    }

    /// The feeds chosen, in the parts' order.
    fn chosen_feeds(&self) -> Vec<(u64, Feed)> {
        self.parts().filter_map(|p| p["id"].as_u64()).map(|p| (p, self.feed(p))).filter(|f| f.1 != Feed::No).collect()
    }

    /// The one request that does it all; the engine commits it.
    pub(super) fn apply_transfer(&mut self, boxes: Boxes, how: How) {
        let mut params = match boxes {
            Boxes::Node(n) => json!({"part": self.id, "node": n}),
            Boxes::Group(g) => json!({"part": self.id, "group": g}),
        };
        let method = match how {
            How::Move => {
                params["to"] = json!(self.transfer.to.first());
                "parts.moveTo"
            }
            How::Copy => {
                params["to"] = json!(self.transfer.to);
                "parts.copyTo"
            }
            How::Share => {
                match self.transfer.bus {
                    Some(bus) => params["bus"] = json!(bus),
                    None => params["name"] = json!(self.boxes_name(boxes)),
                }
                let from: Vec<Value> = self.chosen_feeds().into_iter().map(|(p, f)| if f == Feed::Send { json!({"part": p, "level": SEND}) } else { json!({"part": p}) }).collect();
                params["from"] = json!(from);
                "parts.share"
            }
        };
        self.say("");
        self.out.push((Request::Edit, method, params));
        self.mode = Mode::List;
        self.b.reset_cursor();
    }

    /// What Apply will change, in words: short lines, as the panel cuts a long one off.
    pub(super) fn changes(&self, boxes: Boxes, how: How) -> Vec<String> {
        let to = &self.transfer.to;
        if how != How::Share && to.is_empty() {
            return vec!["Nothing yet: choose where".into()];
        }
        let (name, from) = (self.boxes_name(boxes), self.part_name(self.id));
        let nodes = self.boxes_nodes(boxes);
        let touches = |w: &&Value| ["from", "to"].iter().any(|k| w[*k].as_u64().is_some_and(|n| nodes.contains(&n)));
        let wires = self.graph["wires"].as_array().into_iter().flatten().filter(|w| w["owner"] != "part").filter(touches).count();
        let roles: Vec<&str> = nodes.iter().filter_map(|n| self.node(*n)).map(role_of).collect();
        let place = if roles.iter().all(|r| *r == "Effect") {
            "last in its chain"
        } else if roles.contains(&"Instrument") {
            "before its effects"
        } else {
            "first in its chain"
        };
        let mut out = Vec::new();
        if how != How::Copy {
            out.push(format!("{name} leaves {from}"));
        }
        match how {
            How::Move => {
                out.extend(to.iter().map(|p| format!("Goes to {}, {place}", self.part_name(*p))));
                out.push("Keeps its settings".into());
            }
            How::Copy => {
                out.extend(to.iter().map(|p| format!("{} gets a copy, {place}", self.part_name(*p))));
                out.push("Each has its own settings from then on".into());
            }
            How::Share => {
                out.push(self.transfer.bus.map_or_else(|| format!("Plays on a new bus, “{name}”"), |b| format!("Plays on {}, last in its chain", self.part_name(b))));
                out.push("Once, for every part that feeds it".into());
                for (p, feed) in self.chosen_feeds() {
                    let now = self.parts().find(|q| q["id"].as_u64() == Some(p)).and_then(|q| q["bus"].as_u64()).filter(|b| *b != 0).map_or("Main".into(), |b| self.part_name(b));
                    let p = self.part_name(p);
                    out.push(if feed == Feed::Output { format!("{p} plays through it, not {now}") } else { format!("{p} sends to it at {}%", percent(SEND)) });
                }
            }
        }
        if wires > 0 {
            out.push(format!("{} from Routing: {wires}", if how == How::Copy { "Copies its wires" } else { "Keeps its wires" }));
        }
        if how != How::Copy {
            out.push("Controls for it alone go too".into());
            out.push(format!("{from}'s other controls let go of it"));
        }
        out.push("One Undo takes it back".into());
        out
    }

    /// The keyboard's name for the group being renamed.
    pub fn entered(&mut self, text: &str) {
        let Some(group) = self.naming.take() else { return };
        let text = text.trim();
        if !text.is_empty() && self.group(group).is_some_and(|g| g["name"] != text) {
            self.edit("parts.groupName", json!({"part": self.id, "group": group, "name": text}));
        }
        self.show();
    }

    pub fn not_entered(&mut self) {
        self.naming = None;
    }

    /// A press on one of this file's rows.
    pub(super) fn press_boxes(&mut self, row: Row) -> Outcome {
        match (row, self.mode) {
            (Row::Group(g), _) => self.mode = Mode::Group(g),
            (Row::Knob(_) | Row::Bus | Row::Feeds(_), _) => {
                self.b.editing = !self.b.editing;
                return Outcome::Stay;
            }
            (Row::Pedal(b), _) => {
                self.stomp(b);
                return Outcome::Stay;
            }
            (Row::Grouping, Mode::Actions(p, i)) => {
                if let Some(Entry::Node(n)) = self.entries_at(p).get(i) {
                    self.mode = Mode::Grouping(*n);
                }
            }
            (Row::GroupTo(last), Mode::Grouping(n)) => self.make_group(n, last),
            (Row::AddKnob, Mode::Group(g)) => self.mode = Mode::Knobs(g, None),
            (Row::KnobOf(n), Mode::Knobs(g, _)) => {
                self.params = None;
                self.mode = Mode::Knobs(g, Some(n));
                self.out.push((Request::Params(n), "params.list", json!({"node": n})));
            }
            (Row::KnobParam(param), Mode::Knobs(g, Some(n))) => {
                self.edit("parts.groupKnob", json!({"part": self.id, "group": g, "node": n, "param": param}));
                self.mode = Mode::Group(g);
            }
            (Row::Rename, Mode::Group(g)) => {
                self.naming = Some(g);
                return Outcome::Prompt("Group name".into(), self.group_name(g));
            }
            (Row::Ungroup, Mode::Group(g)) => {
                let page = self.group_run(g).map_or(Mode::List, |r| r.0.page());
                self.edit("parts.ungroup", json!({"part": self.id, "group": g}));
                self.mode = page;
            }
            (Row::Footswitch, _) => {
                let Some(boxes) = self.boxes() else { return Outcome::Stay };
                self.ask_switches();
                self.mode = Mode::Switches(boxes);
            }
            (Row::NoSwitch, Mode::Switches(b)) => self.choose_switch(b, None),
            (Row::Stomper(i), Mode::Switches(b)) => self.choose_switch(b, Some(i)),
            (Row::Send(how), _) => self.begin_transfer(how),
            (Row::To(p), Mode::Transfer(_, how)) => {
                self.choose_part(how, p);
                return Outcome::Stay;
            }
            (Row::Apply, Mode::Transfer(b, how)) => self.apply_transfer(b, how),
            _ => return Outcome::Stay,
        }
        self.b.reset_cursor();
        Outcome::Stay
    }
}

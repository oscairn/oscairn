// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play's knob row (hosts/standalone/PlayView.cpp): a tile for each knob under the device's screen showing
//! what that knob plays now, laid out and drawn by the grid (`grid::row_layout`, `TileRow`), banks paged by a
//! button, the Performance's controls or the selected part's own, and Learn (a control moved on the panel,
//! then the target touched). What each knob plays is resolved as the engine resolves it (knobs.rs); the part
//! and the group's page are published to the engine (`controllers.view` `part` and `positions`, as
//! `Engine::setKnobPart` and `setControlPosition` do), so the knobs play what the tiles show. The screen page
//! stays empty: with none, a device's screen knobs play Play's knob row (docs/control-protocol.md).

use crate::grid::{self, Control, Face, Param};
use crate::knobs::{self, Group, Layer, Override, Role, Slot, Source, Target};
use crate::play::Part;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// params.list of a node.
    List(u64),
    Assignments,
    /// controllers.sceneSelect: the control selecting scenes in every Performance.
    SceneSelect,
    Values,
    /// params.text of a node's parameter at a value (its bits).
    Text(u64, u32, u64),
    /// A change of what a knob plays; its refusal is said.
    Set,
    /// controllers.view: the part and page the knobs follow.
    View,
    /// controllers.get: where the controls' moves stand, the baseline for Learn.
    Touches,
    /// assignments.set: what Learn did.
    Assign,
}

pub type Out = (Request, &'static str, Value);

/// What the cursor can be on: the row's bank arrows, a knob's tile, Learn's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Previous bank (or row), left edge arrow.
    PrevPage,
    /// Next bank (or row), right edge arrow.
    NextPage,
    Tile(usize),
    /// Learn: back to what the knob plays by default.
    Default,
    /// Learn: finished.
    Done,
}

/// Where the cursor went when a move left the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Stay,
    Up,
    Down,
}

/// A tile narrower than this puts only the parameter's name, not its plugin's too (PlayView.cpp `Knob::narrow`).
const NARROW: f32 = 200.;
/// Values' texts kept before those of values no longer shown go.
const MAX_TEXTS: usize = 4096;

pub struct Row {
    /// The device's control groups (its profile's) and the one the row shows; with none, a computer's four knobs.
    groups: Vec<Group>,
    group: Option<usize>,
    fallback: Group,
    can_learn: bool,
    graph: Value,
    /// The Performance's assignments, all of them (a screen group's knobs take none).
    overrides: Vec<Override>,
    scene_select: String,
    /// The targets Play's controls panel shows, whose values are followed as the knobs' are.
    watched: Vec<Target>,
    /// A node's parameters, and the revision they were read at; the revisions asked for.
    lists: HashMap<u64, (u64, Vec<Param>)>,
    asked: HashMap<u64, u64>,
    source: Source,
    selected: u32,
    part_controls: bool,
    page: usize,
    slots: Vec<Slot>,
    banks: usize,
    values: HashMap<(u64, u32), f64>,
    texts: HashMap<(u64, u32, u64), String>,
    controls: HashMap<u32, f64>,
    /// A value a finger or the dial is moving, shown over the engine's.
    local: Option<(Target, f64)>,
    pub cursor: Option<Stop>,
    /// The tile whose value the dial changes (after a press), or a finger holds.
    editing: Option<usize>,
    /// The parameter whose gesture is open.
    gesture: Option<(u64, u32)>,
    learning: bool,
    /// The control moved last, for Learn: its identity ("knob:3"), what the engine said last, and the baseline.
    learn_from: String,
    touched: String,
    touches: u64,
    seen: u64,
    baseline: bool,
    published: Option<(u32, Option<(usize, usize)>)>,
    /// A new connection: the engine has not yet said what the knobs follow, and nothing is published over it.
    asking: bool,
    /// The page is the engine's, and the lists its banks are counted from are not all read: not wrapped yet, or published.
    restoring: bool,
    /// The empty models every tile shares, so an unchanged tile compares equal and is not set again.
    no_choices: slint::ModelRc<slint::SharedString>,
    no_icons: slint::ModelRc<i32>,
    pub message: String,
    pub out: Vec<Out>,
}

/// A control's value as the Controls screen shows it: a whole percent (`described`, `Target::Control`).
pub(crate) fn percent(v: f64) -> String {
    format!("{:.0}%", v * 100.)
}

fn tidy(v: f64) -> String {
    if v == v.trunc() { format!("{v:.0}") } else { format!("{v:.2}") }
}

fn db(level: f64) -> String {
    if level > 0. { format!("{:.1} dB", 20. * level.log10()) } else { "\u{2212}\u{221e} dB".into() }
}

impl Row {
    /// A row for a device's control groups (empty: a computer's, four knobs).
    pub fn new(groups: Vec<Group>) -> Row {
        let group = knobs::knob_group(&groups);
        // Learn is for a device with knobs to move: an assign group of them (a screen group's are never overridden).
        let can_learn = groups.iter().any(|g| g.role == Role::Assign && (g.kind == "knobs" || g.kind == "encoders"));
        Row {
            groups,
            group,
            fallback: Group { role: Role::Assign, kind: "knobs".into(), count: 4, rows: vec![], modes: vec![], functions: vec![], paged: false },
            can_learn,
            graph: Value::Null,
            overrides: vec![],
            scene_select: String::new(),
            watched: vec![],
            lists: HashMap::new(),
            asked: HashMap::new(),
            source: Source::default(),
            selected: 0,
            part_controls: false,
            page: 0,
            slots: vec![],
            banks: 1,
            values: HashMap::new(),
            texts: HashMap::new(),
            controls: HashMap::new(),
            local: None,
            cursor: None,
            editing: None,
            gesture: None,
            learning: false,
            learn_from: String::new(),
            touched: String::new(),
            touches: 0,
            seen: 0,
            baseline: false,
            published: None,
            asking: false,
            restoring: false,
            no_choices: Default::default(),
            no_icons: Default::default(),
            message: String::new(),
            out: vec![],
        }
    }

    /// The groups resolution reads and the one shown among them.
    fn shown(&self) -> (Vec<Group>, usize) {
        match self.group {
            Some(g) => (self.groups.clone(), g),
            None => (vec![self.fallback.clone()], 0),
        }
    }

    /// The Performance's assignments, as last read.
    pub fn assigned(&self) -> &[Override] {
        &self.overrides
    }

    /// The device's control groups, in its panel's order.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// The targets the controls panel shows: their parameters and values are read, and followed from then on.
    pub fn watch(&mut self, targets: Vec<Target>) {
        if targets != self.watched {
            self.watched = targets;
            self.resolve();
        }
    }

    pub fn watched(&self) -> &[Target] {
        &self.watched
    }

    /// A target's name on its own: a parameter's without its plugin's.
    pub fn label_of(&self, t: Target) -> String {
        match t {
            Target::Parameter { node, param } => self.param(node, param).map(|p| p.name.clone()).unwrap_or_default(),
            t => self.source.name_of(&t),
        }
    }

    pub fn can_learn(&self) -> bool {
        self.can_learn
    }

    pub fn learning(&self) -> bool {
        self.learning
    }

    /// Learn has a control moved, and waits for what it should play.
    pub fn learning_from(&self) -> bool {
        self.learning && !self.learn_from.is_empty()
    }

    pub fn learn_from(&self) -> &str {
        &self.learn_from
    }

    /// When no hardware profile defines a knob group (desktop / tablet), show 8 knobs on wide screens and 4 on compact (#999).
    pub fn set_wide(&mut self, wide: bool) -> bool {
        let count = if wide { 8 } else { 4 };
        if self.group.is_none() && self.fallback.count != count {
            self.fallback.count = count;
            self.resolve();
            return true;
        }
        false
    }

    /// Which part's controls the knobs currently follow (0 = Performance).
    pub fn selected_part(&self) -> u32 {
        self.owner()
    }

    /// A part chosen (0 = Master / Performance): strip selection directly drives whose knobs show (#999).
    pub fn select(&mut self, part: u32) {
        let want_part = part != 0;
        if part != self.selected || self.part_controls != want_part {
            self.selected = part;
            self.part_controls = want_part;
            self.page = 0;
            self.chosen();
        }
    }

    /// The person chose what the knobs follow: published whatever the engine had.
    fn chosen(&mut self) {
        self.asking = false;
        self.restoring = false;
        self.resolve();
    }

    /// A new connection, perhaps to an engine that has played on without a screen: its `controllers` say what the knobs
    /// follow, taken over by `follow` rather than published over.
    pub fn connected(&mut self) {
        self.asking = true;
    }

    /// The first `controllers` of a connection: the part and page the engine's knobs follow are the row's.
    fn follow(&mut self, params: &Value) {
        if !std::mem::take(&mut self.asking) {
            return;
        }
        let Some(part) = params["part"].as_u64() else { return self.resolve() };
        self.part_controls = part != 0;
        if part != 0 {
            self.selected = part as u32;
        }
        self.page = self.group.and_then(|g| params["positions"][g].as_u64()).unwrap_or(0) as usize;
        self.published = Some((self.owner(), self.group.map(|g| (g, self.page))));
        self.restoring = true;
        self.resolve();
    }

    fn owner(&self) -> u32 {
        if self.part_controls && self.selected != 0 { self.selected } else { 0 }
    }

    fn rebuild(&mut self) {
        let lists = &self.lists;
        self.source = Source::from_graph(&self.graph, self.overrides.clone(), &|n| lists.get(&n).map(|(_, l)| knobs::assignable(l)));
        self.source.scene_select.clone_from(&self.scene_select);
    }

    /// graph.get: the parts, controls and scenes; each plugin's parameters read when new or changed; the
    /// overrides read again (an edit may have moved one), as are the assignments when `all` of them are shown.
    pub fn graph(&mut self, graph: &Value, all: bool) {
        self.graph = graph.clone();
        // The row lives as long as the UI and every Performance brings plugins with new ids: what was read of those gone is let go.
        if let Some(nodes) = graph["nodes"].as_array() {
            let live: std::collections::HashSet<u64> = nodes.iter().filter_map(|n| n["id"].as_u64()).collect();
            self.lists.retain(|n, _| live.contains(n));
            self.asked.retain(|n, _| live.contains(n));
            self.values.retain(|(n, _), _| live.contains(n));
            self.texts.retain(|(n, _, _), _| live.contains(n));
        }
        if self.selected != 0 && !graph["parts"].as_array().is_some_and(|p| p.iter().any(|p| p["id"].as_u64() == Some(u64::from(self.selected)))) {
            self.selected = 0;
            self.part_controls = false;
            self.page = 0;
            self.restoring = false;
        }
        for c in graph["controls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(v)) = (c["id"].as_u64(), c["value"].as_f64()) {
                if !matches!(self.local, Some((Target::Control(l), _)) if u64::from(l) == id) {
                    self.controls.insert(id as u32, v);
                }
            }
        }
        if all || self.overridable() {
            self.out.push((Request::Assignments, "assignments.get", json!({})));
            self.out.push((Request::SceneSelect, "controllers.sceneSelect", json!({})));
        }
        self.rebuild();
        self.resolve();
    }

    /// Whether overrides play on the row's knobs: not on a screen group's (never overridden).
    fn overridable(&self) -> bool {
        self.group.is_none_or(|g| self.groups[g].role != Role::Screen)
    }

    /// The parameters of the nodes resolution reads, asked for when new or changed: those of the part whose own
    /// controls the knobs follow, and those overrides name; the Performance's controls need none. The overrides
    /// are read where they play.
    /// True once all of them are read.
    fn ask_needed(&mut self) -> bool {
        let mut nodes: Vec<u64> = Vec::new();
        let owner = self.owner();
        for p in self.graph["parts"].as_array().into_iter().flatten() {
            if p["id"].as_u64() == Some(u64::from(owner)) && owner != 0 {
                crate::play::chain_nodes(&p["chain"], &p["splits"], 0, &mut nodes);
            }
        }
        let lone = self.slots.iter().map(|s| s.target).chain(self.watched.iter().copied()).map(|t| self.shown_as(t));
        for t in self.overrides.iter().filter(|_| self.overridable()).map(|o| o.target).chain(self.watched.iter().copied()).chain(lone) {
            if let Target::Parameter { node, .. } = t {
                nodes.push(node);
            }
        }
        let mut read = true;
        for id in nodes {
            read &= self.lists.contains_key(&id);
            let revision = self.graph["nodes"].as_array().and_then(|n| n.iter().find(|n| n["id"].as_u64() == Some(id))).and_then(|n| n["parameterRevision"].as_u64()).unwrap_or(0);
            if self.lists.get(&id).map(|l| l.0) != Some(revision) && self.asked.get(&id) != Some(&revision) {
                self.asked.insert(id, revision);
                self.out.push((Request::List(id), "params.list", json!({"node": id})));
            }
        }
        read
    }

    /// What each knob plays at the page and part now, published to the engine when the part or the page moved,
    /// and the values of what they play asked for.
    fn resolve(&mut self) {
        let read = self.ask_needed();
        let owner = self.owner();
        let (groups, which) = self.shown();
        self.banks = self.source.positions(&groups[which], owner).max(1);
        self.restoring &= self.graph.is_null() || !read;
        if !self.restoring {
            self.page %= self.banks;
        }
        self.slots = self.source.resolve(&groups, which, owner, self.page % self.banks);
        self.ask_needed(); // the parameters of the knobs' lone-parameter controls
        // The engine plays the same: the part the knobs follow, and the group's page.
        let place = self.group.map(|g| (g, self.page));
        if self.published != Some((owner, place)) && !self.graph.is_null() && !self.asking && !self.restoring {
            let mut view = json!({"part": owner});
            if let Some((g, p)) = place {
                view["positions"] = json!([{"group": g, "position": p}]);
            }
            self.published = Some((owner, place));
            self.out.push((Request::View, "controllers.view", view));
        }
        let mut wanted: Vec<Value> = Vec::new();
        for t in self.slots.iter().map(|s| s.target).chain(self.watched.iter().copied()) {
            if let Target::Parameter { node, param } = self.shown_as(t) {
                wanted.push(json!({"node": node, "param": param}));
            }
        }
        if !wanted.is_empty() {
            self.out.push((Request::Values, "params.get", json!({"values": wanted})));
        }
    }

    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) {
        match (request, result) {
            (Request::List(node), Ok(r)) => {
                let revision = self.asked.get(&node).copied().unwrap_or(0);
                self.lists.insert(node, (revision, grid::parse(&r)));
                self.rebuild();
                self.resolve();
            }
            (Request::Assignments, Ok(r)) => {
                let overrides = Override::parse(&r);
                if overrides != self.overrides {
                    self.overrides = overrides;
                    self.rebuild();
                    self.resolve();
                }
            }
            (Request::SceneSelect, Ok(r)) => {
                let control = r["control"].as_str().unwrap_or_default();
                if control != self.scene_select {
                    self.scene_select = control.into();
                    self.rebuild();
                    self.resolve();
                }
            }
            (Request::Values, Ok(r)) => {
                for v in r["values"].as_array().into_iter().flatten() {
                    if let (Some(n), Some(p), Some(x)) = (v["node"].as_u64(), v["param"].as_u64(), v["value"].as_f64()) {
                        self.value_arrived(n, p as u32, x);
                    }
                }
            }
            (Request::Text(n, p, bits), Ok(r)) => {
                if let Some(t) = r["text"].as_str() {
                    self.texts.insert((n, p, bits), t.to_string());
                }
            }
            (Request::Touches, Ok(r)) => {
                self.touched = r["touched"].as_str().unwrap_or_default().into();
                self.touches = r["touches"].as_u64().unwrap_or(0);
                if self.baseline {
                    self.baseline = false;
                    self.seen = self.touches;
                }
            }
            (Request::Set | Request::Assign, Err(e)) if e.code != 0 => self.message = crate::client::refusal(&e),
            (Request::Assign, Ok(_)) => self.out.push((Request::Assignments, "assignments.get", json!({}))),
            _ => {}
        }
    }

    fn value_arrived(&mut self, node: u64, param: u32, value: f64) {
        if self.gesture == Some((node, param)) {
            return;
        }
        self.values.insert((node, param), value);
        // A control moved for a whole set would leave a text for every place it passed: only those shown are kept then.
        if self.texts.len() >= MAX_TEXTS {
            let values = &self.values;
            self.texts.retain(|(n, p, bits), _| values.get(&(*n, *p)).is_some_and(|v| v.to_bits() == *bits));
        }
        self.ask_text(node, param, value);
    }

    fn ask_text(&mut self, node: u64, param: u32, value: f64) {
        let key = (node, param, value.to_bits());
        if !self.texts.contains_key(&key) && !self.out.iter().any(|o| o.0 == Request::Text(node, param, value.to_bits())) {
            self.out.push((Request::Text(node, param, value.to_bits()), "params.text", json!({"node": node, "param": param, "value": value})));
        }
    }

    /// params.changed: the values that moved.
    pub fn changed(&mut self, params: &Value) {
        for c in params["changes"].as_array().into_iter().flatten() {
            if c["kind"] != "value" {
                continue;
            }
            if let (Some(n), Some(p), Some(v)) = (c["node"].as_u64(), c["param"].as_u64(), c["value"].as_f64()) {
                let moved = Target::Parameter { node: n, param: p as u32 };
                if self.slots.iter().map(|s| s.target).chain(self.watched.iter().copied()).any(|t| self.shown_as(t) == moved) {
                    self.value_arrived(n, p as u32, v);
                }
            }
        }
    }

    /// controls.changed: the Performance's and parts' controls that moved.
    pub fn controls(&mut self, params: &Value) {
        for c in params["controls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(v)) = (c["control"].as_u64(), c["value"].as_f64()) {
                if !matches!(self.local, Some((Target::Control(l), _)) if u64::from(l) == id) {
                    self.controls.insert(id as u32, v);
                }
                // A shown control on one parameter: that parameter's value (and so its text) is asked again.
                let shown = self.slots.iter().map(|s| s.target).chain(self.watched.iter().copied()).any(|t| t == Target::Control(id as u32));
                if let (true, Some(Target::Parameter { node, param })) = (shown, self.lone(id as u32)) {
                    self.out.push((Request::Values, "params.get", json!({"values": [{"node": node, "param": param}]})));
                }
            }
        }
    }

    /// A control's only target when that is one parameter it sets (not modulates): the control shows that parameter's own
    /// text and step (issue #945, as the control popup does, #929); any other shows a percent.
    fn lone(&self, id: u32) -> Option<Target> {
        let c = self.graph["controls"].as_array()?.iter().find(|c| c["id"].as_u64() == Some(u64::from(id)))?;
        let t = c["targets"].as_array().filter(|t| t.len() == 1)?.first().filter(|t| t["kind"] == "parameter" && t["relative"] != true)?;
        Some(Target::Parameter { node: t["node"].as_u64()?, param: t["param"].as_u64()? as u32 })
    }

    /// A target as it is shown and followed: a lone-parameter control as its parameter.
    fn shown_as(&self, t: Target) -> Target {
        match t {
            Target::Control(id) => self.lone(id).unwrap_or(t),
            t => t,
        }
    }

    /// controllers: the control moved last and how many moves so far (what Learn waits for).
    pub fn controllers(&mut self, params: &Value) {
        self.follow(params);
        let (Some(touches), Some(touched)) = (params["touches"].as_u64(), params["touched"].as_str()) else { return };
        self.touches = touches;
        self.touched = touched.into();
        if self.learning && !self.baseline && touches != self.seen {
            self.seen = touches;
            self.learn_from = touched.into();
        }
    }

    // What a knob shows.

    fn param(&self, node: u64, param: u32) -> Option<&Param> {
        self.lists.get(&node).and_then(|l| l.1.iter().find(|p| p.id == param))
    }

    /// A part's send to a bus as the graph has it; none: 0.
    fn send(&self, part: u32, bus: u32) -> f64 {
        let found = |list: &Value, key: &str, id: u32| list.as_array().and_then(|l| l.iter().find(|x| x[key].as_u64() == Some(u64::from(id))).cloned());
        found(&self.graph["parts"], "id", part).and_then(|p| found(&p["sends"], "bus", bus)).and_then(|s| s["level"].as_f64()).unwrap_or(0.)
    }

    fn bypassed(&self, node: u64) -> bool {
        self.graph["nodes"].as_array().is_some_and(|n| n.iter().any(|n| n["id"].as_u64() == Some(node) && n["enabled"] == false))
    }

    /// Where a target stands, 0 to 1, and its text.
    pub fn standing(&self, t: Target, parts: &[Part], scene: u64) -> (f64, String) {
        // A lone-parameter control, once its parameter is read: the parameter's own (issue #945).
        if let Target::Parameter { node, param } = self.shown_as(t) {
            if t != self.shown_as(t) && self.texts.contains_key(&(node, param, self.values.get(&(node, param)).copied().unwrap_or(f64::NAN).to_bits())) {
                return self.standing(Target::Parameter { node, param }, parts, scene);
            }
        }
        if let Some((_, v)) = self.local.filter(|l| l.0 == t) {
            return self.described(t, v, parts, scene);
        }
        let value = match t {
            Target::Parameter { node, param } => self.values.get(&(node, param)).copied().or_else(|| self.param(node, param).map(|p| p.default)).unwrap_or(0.),
            Target::Control(id) => self.controls.get(&id).copied().unwrap_or(0.),
            Target::PartLevel(id) => parts.iter().find(|p| p.id == id).map_or(0., |p| p.level),
            Target::PartMute(id) => parts.iter().find(|p| p.id == id).map_or(0., |p| if p.mute { 1. } else { 0. }),
            Target::SendLevel { part, bus } => self.send(part, bus),
            Target::PartPan(id) => parts.iter().find(|p| p.id == id).map_or(0.5, |p| (p.pan + 1.0) / 2.0),
            Target::Bypass(node) => f64::from(self.bypassed(node)),
            Target::Scene(id) => (u64::from(id) == scene) as u8 as f64,
            Target::RoleOffset(_) => 0.5,
            Target::None | Target::Transport | Target::Panic => 0.,
        };
        self.described(t, value, parts, scene)
    }

    fn described(&self, t: Target, v: f64, _parts: &[Part], scene: u64) -> (f64, String) {
        match t {
            Target::Parameter { node, param } => {
                let text = self.texts.get(&(node, param, v.to_bits())).cloned().unwrap_or_else(|| if self.values.contains_key(&(node, param)) || self.local.is_some() { tidy(v) } else { String::new() });
                (self.param(node, param).map_or(v, |p| p.norm(v)), text)
            }
            Target::Control(_) => (v, percent(v)),
            Target::PartLevel(_) | Target::SendLevel { .. } => (v, db(v)),
            Target::PartPan(_) => {
                let p = ((v * 2.0 - 1.0) * 100.0).round() as i32;
                (v, if p == 0 { "C".into() } else if p < 0 { format!("L{}", -p) } else { format!("R{p}") })
            }
            Target::PartMute(_) => (v, if v >= 0.5 { "Muted" } else { "On" }.into()),
            Target::Scene(id) => (v, if u64::from(id) == scene { "Playing" } else { "Scene" }.into()),
            Target::Bypass(_) => (v, if v >= 0.5 { "Bypassed" } else { "On" }.into()),
            Target::RoleOffset(_) => {
                let p = ((v - 0.5) * 200.0).round() as i32;
                (v, if p == 0 { "0%".into() } else if p > 0 { format!("+{p}%") } else { format!("{p}%") })
            }
            Target::Transport => (0., "Transport".into()),
            Target::Panic => (0., "All notes off".into()),
            Target::None => (0., String::new()),
        }
    }

    /// The control a knob's tile has: a knob, a switch for a mute, the value alone where nothing can be turned.
    fn control_of(t: Target) -> Control {
        match t {
            Target::Parameter { .. } | Target::Control(_) | Target::PartLevel(_) | Target::PartPan(_) | Target::SendLevel { .. } | Target::RoleOffset(_) => Control::Knob,
            Target::PartMute(_) | Target::Bypass(_) => Control::Switch,
            Target::Scene(_) | Target::Transport | Target::Panic | Target::None => Control::Value,
        }
    }

    /// The tiles, placed by `grid::row_layout` in `width` x `height` with `gap`, with each knob's name, value
    /// and where it stands.
    pub fn tiles(&self, width: f32, height: f32, gap: f32, parts: &[Part], scene: u64) -> Vec<crate::GridTile> {
        let rects = grid::row_layout(self.slots.len(), width, height, gap);
        let narrow = rects.first().is_some_and(|r| r.w < NARROW);
        let learning = self.learning_from();
        self.slots
            .iter()
            .zip(&rects)
            .enumerate()
            .map(|(i, (slot, rect))| {
                let (norm, value) = self.standing(slot.target, parts, scene);
                let label = if narrow { slot.label.rsplit(": ").next().unwrap_or(&slot.label) } else { &slot.label };
                let name = if slot.layer == Layer::Override { format!("{label} \u{b7} Override") } else { label.to_string() };
                let (name, value) = if slot.target == Target::None { ("–".to_string(), String::new()) } else { (name, value) };
                let control = Row::control_of(slot.target);
                let mut tile = grid::row_tile(*rect, &Face { control, name: &name, value: &value, norm, on: norm >= 0.5, cursor: self.cursor == Some(Stop::Tile(i)), editing: self.editing == Some(i) || (learning && slot.target != Target::None) });
                tile.choices = self.no_choices.clone();
                tile.icons = self.no_icons.clone();
                tile
            })
            .collect()
    }

    /// What each of the screen's knobs plays, its name and value; nothing for one that plays nothing (issue #473).
    pub fn knob_labels(&self, count: usize, parts: &[Part], scene: u64) -> Vec<String> {
        let mut labels: Vec<String> = self.slots.iter().take(count).map(|s| if s.target == Target::None { String::new() } else { format!("{} {}", s.label.rsplit(": ").next().unwrap_or(&s.label), self.standing(s.target, parts, scene).1).trim_end().into() }).collect();
        labels.resize(count, String::new());
        labels
    }

    /// The bank's name above the row.
    pub fn bank(&self) -> String {
        self.slots.iter().map(|s| s.bank.as_str()).find(|b| !b.is_empty()).map(String::from).unwrap_or_else(|| "Knobs".into())
    }

    /// The row's bank pager buttons (left ‹ and right › edge arrows) when there are several banks (#999).
    pub fn buttons(&self, _parts: &[Part]) -> Vec<(Stop, String, bool)> {
        if self.learning || self.banks <= 1 {
            return Vec::new();
        }
        let (groups, which) = self.shown();
        let g = &groups[which];
        let label = if g.rows.is_empty() {
            format!("{}/{}", self.page % self.banks + 1, self.banks)
        } else {
            g.rows[self.page % g.rows.len()].0.clone()
        };
        vec![(Stop::PrevPage, "‹".to_string(), false), (Stop::NextPage, label, false)]
    }

    /// The stops the cursor visits, in left-to-right order: ‹, the knobs that play something, ›, Learn's two.
    pub fn stops(&self, _parts: &[Part]) -> Vec<Stop> {
        let mut out = Vec::new();
        if !self.learning && self.banks > 1 {
            out.push(Stop::PrevPage);
        }
        out.extend(self.slots.iter().enumerate().filter(|(_, s)| s.target != Target::None).map(|(i, _)| Stop::Tile(i)));
        if !self.learning && self.banks > 1 {
            out.push(Stop::NextPage);
        }
        if self.learning {
            if self.learning_from() {
                out.push(Stop::Default);
            }
            out.push(Stop::Done);
        }
        out
    }

    // Learn.

    pub fn learn(&mut self, on: bool) {
        self.learning = on;
        self.learn_from.clear();
        self.cursor = None;
        self.end_edit();
        if on {
            self.baseline = true;
            self.out.push((Request::Touches, "controllers.get", json!({})));
        }
    }

    /// What Learn was waiting for is named: the control moved last plays it from now on.
    pub fn learn_target(&mut self, t: Target) -> bool {
        if !self.learning_from() || t == Target::None {
            return false;
        }
        self.assign(t);
        true
    }

    fn assign(&mut self, t: Target) {
        let mut params = t.json();
        params["control"] = json!(self.learn_from);
        self.out.push((Request::Assign, "assignments.set", params));
        self.learn(false);
    }

    // The knobs' own changes.

    fn adjustable(t: Target) -> bool {
        matches!(Row::control_of(t), Control::Knob | Control::Switch)
    }

    fn begin(&mut self, t: Target) {
        if let Target::Parameter { node, param } = t {
            if self.gesture != Some((node, param)) {
                self.end_gesture();
                self.gesture = Some((node, param));
                self.out.push((Request::Set, "params.gesture", json!({"node": node, "param": param, "begin": true})));
            }
        }
    }

    fn end_gesture(&mut self) {
        if let Some((node, param)) = self.gesture.take() {
            self.out.push((Request::Set, "params.gesture", json!({"node": node, "param": param, "begin": false})));
        }
    }

    fn end_edit(&mut self) {
        self.end_gesture();
        self.editing = None;
        self.local = None;
    }

    /// A target set to `v` (its own units): what the engine is asked for it.
    fn set(&mut self, t: Target, v: f64, parts: &[Part]) {
        self.local = Some((t, v));
        self.message.clear();
        match t {
            Target::Parameter { node, param } => {
                self.values.insert((node, param), v);
                self.out.push((Request::Set, "params.set", json!({"values": [{"node": node, "param": param, "value": v}]})));
                self.ask_text(node, param, v);
            }
            Target::Control(id) => {
                self.controls.insert(id, v);
                self.out.push((Request::Set, "controls.set", json!({"control": id, "value": v})));
            }
            Target::PartLevel(id) => {
                let mute = parts.iter().find(|p| p.id == id).is_some_and(|p| p.mute);
                self.out.push((Request::Set, "parts.level", json!({"part": id, "level": v, "mute": mute})));
                self.out.push((Request::Set, "graph.commit", json!({})));
            }
            Target::PartMute(id) => {
                let level = parts.iter().find(|p| p.id == id).map_or(1., |p| p.level);
                self.out.push((Request::Set, "parts.level", json!({"part": id, "level": level, "mute": v >= 0.5})));
                self.out.push((Request::Set, "graph.commit", json!({})));
            }
            Target::SendLevel { part, bus } => {
                self.out.push((Request::Set, "parts.send", json!({"part": part, "bus": bus, "level": v})));
                self.out.push((Request::Set, "graph.commit", json!({})));
            }
            Target::Bypass(node) => {
                self.out.push((Request::Set, "graph.enable", json!({"node": node, "enabled": v < 0.5})));
                self.out.push((Request::Set, "graph.commit", json!({})));
            }
            Target::PartPan(id) => {
                let pan = v * 2.0 - 1.0;
                self.out.push((Request::Set, "parts.pan", json!({"part": id, "pan": pan})));
                self.out.push((Request::Set, "graph.commit", json!({})));
            }
            Target::RoleOffset(_) | Target::Scene(_) | Target::Transport | Target::Panic | Target::None => {}
        }
    }

    /// The value of a target `by` steps on: a stepped parameter's step, else a hundredth of its range.
    fn stepped(&self, t: Target, now: f64, by: i64) -> f64 {
        match t {
            Target::Parameter { node, param } => {
                let Some(p) = self.param(node, param) else { return now };
                let step = if p.stepped { 1. } else { (p.max - p.min) / 100. };
                let to = (now + step * by as f64).clamp(p.min.min(p.max), p.max.max(p.min));
                if p.stepped { to.round() } else { to }
            }
            Target::PartMute(_) | Target::Bypass(_) => if now >= 0.5 { 0. } else { 1. },
            _ => (now + 0.01 * by as f64).clamp(0., 1.),
        }
    }

    fn raw(&self, t: Target, parts: &[Part]) -> f64 {
        match t {
            Target::Parameter { node, param } => self.values.get(&(node, param)).copied().or_else(|| self.param(node, param).map(|p| p.default)).unwrap_or(0.),
            Target::Control(id) => self.controls.get(&id).copied().unwrap_or(0.),
            Target::PartLevel(id) => parts.iter().find(|p| p.id == id).map_or(0., |p| p.level),
            Target::PartMute(id) => parts.iter().find(|p| p.id == id).map_or(0., |p| if p.mute { 1. } else { 0. }),
            Target::SendLevel { part, bus } => self.send(part, bus),
            Target::Bypass(node) => f64::from(self.bypassed(node)),
            _ => 0.,
        }
    }

    /// A finger on tile `i`: Learn names its target; else a gesture begins.
    pub fn grab(&mut self, i: usize) -> bool {
        let Some(t) = self.slots.get(i).map(|s| s.target) else { return false };
        if self.learning_from() {
            self.learn_target(t);
            return true;
        }
        if t == Target::None || !Row::adjustable(t) {
            return false;
        }
        self.cursor = None;
        self.editing = Some(i);
        self.begin(t);
        true
    }

    /// A finger dragged tile `i`'s knob to `norm` of its travel.
    pub fn drag(&mut self, i: usize, norm: f32, parts: &[Part]) {
        let Some(t) = self.slots.get(i).map(|s| s.target) else { return };
        if self.editing != Some(i) {
            return;
        }
        let to = match t {
            Target::Parameter { node, param } => match self.param(node, param) {
                Some(p) => {
                    let v = p.denorm(f64::from(norm));
                    if p.stepped { v.round() } else { v }
                }
                None => return,
            },
            Target::Control(_) | Target::PartLevel(_) | Target::PartPan(_) | Target::SendLevel { .. } => (f64::from(norm) * 100.).round() / 100.,
            _ => return,
        };
        if self.local.map(|l| l.1) != Some(to) {
            self.set(t, to, parts);
        }
    }

    pub fn release(&mut self) {
        self.end_edit();
    }

    /// A tap on a switch tile (a mute): Learn names it; else it flips.
    pub fn tap(&mut self, i: usize, parts: &[Part]) {
        let Some(t) = self.slots.get(i).map(|s| s.target) else { return };
        if self.learn_target(t) {
            return;
        }
        if matches!(t, Target::PartMute(_) | Target::Bypass(_)) {
            let to = self.stepped(t, self.raw(t, parts), 1);
            self.set(t, to, parts);
            self.local = None;
        }
    }

    /// A tap on a button (by its place among `buttons`), or on Learn's.
    pub fn press_stop(&mut self, stop: Stop, parts: &[Part], scene: u64) {
        let _ = scene;
        match stop {
            Stop::PrevPage => {
                self.page = (self.page % self.banks + self.banks - 1) % self.banks;
                self.chosen();
            }
            Stop::NextPage => {
                self.page = (self.page % self.banks + 1) % self.banks;
                self.chosen();
            }
            Stop::Tile(i) => {
                let Some(t) = self.slots.get(i).map(|s| s.target) else { return };
                if self.learn_target(t) {
                    return;
                }
                match Row::control_of(t) {
                    Control::Switch => self.tap(i, parts),
                    Control::Knob => {
                        if self.editing == Some(i) {
                            self.end_edit();
                        } else {
                            self.end_edit();
                            self.editing = Some(i);
                            self.begin(t);
                        }
                    }
                    _ => {}
                }
            }
            Stop::Default => {
                if self.learning_from() {
                    let mut params = Target::None.json();
                    params["control"] = json!(self.learn_from);
                    self.out.push((Request::Assign, "assignments.set", params));
                    self.learn(false);
                }
            }
            Stop::Done => self.learn(false),
        }
    }

    // The cursor.

    /// The dial: `by` steps along the stops, or on a value being changed.
    pub fn move_by(&mut self, by: i64, parts: &[Part]) -> Leave {
        if let (Some(i), Some(_)) = (self.editing, self.cursor) {
            if let Some(t) = self.slots.get(i).map(|s| s.target) {
                let now = self.local.filter(|l| l.0 == t).map_or_else(|| self.raw(t, parts), |l| l.1);
                let to = self.stepped(t, now, by.signum());
                if to != now {
                    self.set(t, to, parts);
                }
            }
            return Leave::Stay;
        }
        let stops = self.stops(parts);
        let at = self.cursor.and_then(|c| stops.iter().position(|s| *s == c));
        let next = match at {
            None => Some(if by < 0 { stops.len().saturating_sub(1) } else { 0 }),
            Some(a) => {
                let n = a as i64 + by;
                if n < 0 {
                    return Leave::Up;
                } else if n >= stops.len() as i64 {
                    return Leave::Down;
                }
                Some(n as usize)
            }
        };
        self.cursor = next.and_then(|n| stops.get(n).copied());
        Leave::Stay
    }

    /// The cursor onto the first stop (coming from above) or the last (from below).
    pub fn enter(&mut self, first: bool, parts: &[Part]) -> bool {
        let stops = self.stops(parts);
        self.cursor = if first { stops.first().copied() } else { stops.last().copied() };
        self.cursor.is_some()
    }

    /// Left and right along the stops.
    pub fn arrow(&mut self, dx: i32, parts: &[Part]) {
        self.move_by(i64::from(dx), parts);
    }

    /// A press on the cursor's stop.
    pub fn confirm(&mut self, parts: &[Part], scene: u64) {
        if let Some(c) = self.cursor {
            self.press_stop(c, parts, scene);
        }
    }

    /// Cancel: ends a value being changed, else Learn's wait for a target, else drops the cursor. False when
    /// there was nothing to give up.
    pub fn cancel(&mut self) -> bool {
        if self.editing.is_some() {
            self.end_edit();
            return true;
        }
        if self.cursor.take().is_some() {
            return true;
        }
        if self.learning {
            self.learn(false);
            return true;
        }
        false
    }

    pub fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }

    pub fn hidden(&mut self) {
        self.cursor = None;
        self.end_edit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The dial shows a parameter in its own units: a whole value without decimals, otherwise two, so a stepped
    // parameter's value and a drag to a hundredth both come out exactly, never more precision than a knob has.
    #[test]
    fn tidy_shows_whole_values_whole_and_rounds_the_rest() {
        assert_eq!(tidy(0.), "0");
        assert_eq!(tidy(1.), "1");
        assert_eq!(tidy(-3.), "-3");
        assert_eq!(tidy(-1.0), "-1");
        assert_eq!(tidy(1.5), "1.50");
        assert_eq!(tidy(-0.25), "-0.25");
        assert_eq!(tidy(0.1 + 0.2), "0.30", "a shifting sum is not shown whole");
    }

    // A part's level in dB: a whole scale reads 0 dB, a tenth is -20 dB, and at or below silence the level is read
    // as minus infinity, never the logarithm of zero. (Finite levels are shown with an ASCII '-' while silence uses
    // the proper U+2212 minus and part.rs's db does too; that is raised, not pinned here.)
    #[test]
    fn db_reads_a_whole_part_as_0_db_and_silence_as_minus_infinity() {
        assert_eq!(db(1.), "0.0 dB");
        assert_eq!(db(0.), "\u{2212}\u{221e} dB");
        assert_eq!(db(-100.), "\u{2212}\u{221e} dB");
    }

    fn plain() -> Row {
        Row::new(vec![])
    }

    // A gig's switches: each Performance's plugins have ids of their own, and the row is the same one all night.
    #[test]
    fn what_was_read_of_a_plugin_goes_with_it() {
        let mut row = plain();
        for node in 1..=500_u64 {
            row.graph(&json!({"nodes": [{"id": node}], "parts": [{"id": 1, "chain": [node]}]}), false);
            row.asked.insert(node, 0);
            row.reply(Request::List(node), Ok(json!({"parameters": [{"id": 7, "name": "Cutoff", "min": 0.0, "max": 1.0}]})));
            row.values.insert((node, 7), 0.5);
            row.texts.insert((node, 7, 0.5_f64.to_bits()), "50%".into());
        }
        assert_eq!((row.lists.len(), row.asked.len(), row.values.len(), row.texts.len()), (1, 1, 1, 1), "only the open Performance's plugin is kept");
        assert!(row.lists.contains_key(&500));
    }

    // What a target shows when it moves: a control as a whole percent, a mute switched On or Muted, a scene marked
    // Playing only while it is, panic and nothing offering nothing to read.
    #[test]
    fn a_target_is_shown_with_its_own_units() {
        assert_eq!(plain().described(Target::Control(1), 0.25, &[], 0), (0.25, "25%".to_string()));
        assert_eq!(plain().described(Target::Control(2), 1., &[], 0), (1., "100%".to_string()));
        assert_eq!(plain().described(Target::PartMute(3), 0.49, &[], 0), (0.49, "On".to_string()));
        assert_eq!(plain().described(Target::PartMute(3), 0.5, &[], 0), (0.5, "Muted".to_string()));
        assert_eq!(plain().described(Target::Scene(4), 0., &[], 4), (0., "Playing".to_string()));
        assert_eq!(plain().described(Target::Scene(4), 0., &[], 5), (0., "Scene".to_string()));
        assert_eq!(plain().described(Target::Panic, 0., &[], 0), (0., "All notes off".to_string()));
        assert_eq!(plain().described(Target::None, 0., &[], 0), (0., String::new()));
        assert_eq!(plain().described(Target::SendLevel { part: 1, bus: 2 }, 1., &[], 0), (1., "0.0 dB".to_string()));
        assert_eq!(plain().described(Target::Bypass(1), 1., &[], 0), (1., "Bypassed".to_string()));
        assert_eq!(plain().described(Target::Transport, 0., &[], 0), (0., "Transport".to_string()));
    }

    // A step moves beside a knob: a mute flips at the middle, and a level or a control goes in hundredths and
    // holds within 0 and 1.
    #[test]
    fn a_step_flips_a_mute_and_holds_a_level_and_a_control() {
        assert_eq!(plain().stepped(Target::PartMute(3), 0.5, 1), 0., "a mute at the middle flips off (On)");
        assert_eq!(plain().stepped(Target::PartMute(3), 0.49, 1), 1., "a mute just under is on");
        assert_eq!(plain().stepped(Target::Control(1), 0.1, -50), 0., "a control is held at zero");
        assert_eq!(plain().stepped(Target::Control(1), 0.9, 50), 1., "a control is held at one");
        assert_eq!(plain().stepped(Target::PartLevel(2), 0., 150), 1., "a level is held at one");
        let stepped = plain().stepped(Target::Control(1), 0.5, 10);
        assert!((stepped - 0.6).abs() < 1e-9, "a control goes up a hundredth {stepped}");
    }

    // A send turns as a level does and a bypass flips as a mute does, each asked for by its own method and committed.
    #[test]
    fn a_send_and_a_bypass_are_played_from_their_tiles() {
        let mut r = plain();
        r.graph(&json!({"nodes": [{"id": 5, "name": "Delay", "enabled": false}], "parts": [{"id": 1, "name": "Keys", "chain": [5], "sends": [{"bus": 2, "level": 0.5}]}, {"id": 2, "name": "Hall"}]}), false);
        let send = Target::SendLevel { part: 1, bus: 2 };
        r.slots = [send, Target::Bypass(5), Target::Transport].map(|target| Slot { target, ..Slot::default() }).to_vec();
        assert_eq!(r.standing(send, &[], 0).0, 0.5);
        assert_eq!(r.standing(Target::Bypass(5), &[], 0), (1., "Bypassed".to_string()));
        assert_eq!(r.standing(Target::SendLevel { part: 9, bus: 2 }, &[], 0).0, 0., "a send that is gone");
        r.out.clear();
        r.cursor = Some(Stop::Tile(0));
        r.press_stop(Stop::Tile(0), &[], 0);
        r.move_by(1, &[]);
        r.press_stop(Stop::Tile(0), &[], 0);
        r.press_stop(Stop::Tile(1), &[], 0);
        r.press_stop(Stop::Tile(2), &[], 0); // the transport's tile only says what the control plays
        let sent: Vec<_> = r.out.iter().map(|(_, m, p)| (*m, p.clone())).collect();
        assert_eq!(sent, vec![("parts.send", json!({"part": 1, "bus": 2, "level": 0.51})), ("graph.commit", json!({})), ("graph.enable", json!({"node": 5, "enabled": true})), ("graph.commit", json!({}))]);
    }

    // #945: a control whose only target is one parameter shows the parameter's own text and stands at its step, on
    // Play's controls panel (`standing`) and in the bar of the screen's knobs (`knob_labels`), as the popup does (#929);
    // a control on several targets keeps its percent.
    #[test]
    fn a_control_on_one_parameter_shows_its_text_and_step() {
        let mut r = plain();
        let one = |node: u64, param: u32| json!([{"kind": "parameter", "node": node, "param": param, "relative": false}]);
        let both = json!([{"kind": "parameter", "node": 5, "param": 2}, {"kind": "parameter", "node": 5, "param": 3}]);
        let controls = json!([{"id": 9, "name": "Bass Coupler", "value": 0.8, "targets": one(5, 2)}, {"id": 10, "name": "Cutoff", "value": 0.3, "targets": one(5, 3)}, {"id": 11, "name": "Macro", "value": 0.25, "targets": both}]);
        r.graph(&json!({"nodes": [{"id": 5, "name": "Organ", "parameterRevision": 2}], "controls": controls}), false);
        assert!(r.out.iter().any(|o| o.0 == Request::List(5)), "the parameter's node is read");
        r.reply(Request::List(5), Ok(json!({"parameters": [{"id": 2, "name": "Bass Coupler", "minimum": 0.0, "maximum": 1.0, "stepped": true}, {"id": 3, "name": "Cutoff", "minimum": 20.0, "maximum": 20020.0}]})));
        r.slots = [9, 10, 11].map(|id| Slot { target: Target::Control(id), label: "Organ: Knob".into(), ..Slot::default() }).to_vec();
        assert_eq!(r.standing(Target::Control(9), &[], 0), (0.8, "80%".to_string()), "a percent until the parameter is read");
        // A move of the control asks the parameter's value, and its text.
        r.out.clear();
        r.controls(&json!({"controls": [{"control": 9, "value": 0.8}, {"control": 10, "value": 0.3}, {"control": 11, "value": 0.25}]}));
        let asked: Vec<_> = r.out.iter().filter(|o| o.1 == "params.get").map(|o| o.2["values"].clone()).collect();
        assert_eq!(asked, [json!([{"node": 5, "param": 2}]), json!([{"node": 5, "param": 3}])]);
        r.reply(Request::Values, Ok(json!({"values": [{"node": 5, "param": 2, "value": 1.0}, {"node": 5, "param": 3, "value": 1020.0}]})));
        assert!(r.out.iter().any(|o| o.0 == Request::Text(5, 2, 1_f64.to_bits())));
        r.reply(Request::Text(5, 2, 1_f64.to_bits()), Ok(json!({"text": "On"})));
        r.reply(Request::Text(5, 3, 1020_f64.to_bits()), Ok(json!({"text": "1.0 kHz"})));
        assert_eq!(r.standing(Target::Control(9), &[], 0), (1., "On".to_string()), "the step, not the control's 0.8");
        assert_eq!(r.standing(Target::Control(10), &[], 0), (0.05, "1.0 kHz".to_string()), "its own units and range");
        assert_eq!(r.standing(Target::Control(11), &[], 0), (0.25, "25%".to_string()), "several targets: a percent");
        assert_eq!(r.knob_labels(3, &[], 0), ["Knob On", "Knob 1.0 kHz", "Knob 25%"]);
        // A move of the parameter itself is followed too.
        r.changed(&json!({"changes": [{"kind": "value", "node": 5, "param": 2, "value": 0.0}]}));
        r.reply(Request::Text(5, 2, 0_f64.to_bits()), Ok(json!({"text": "Off"})));
        assert_eq!(r.standing(Target::Control(9), &[], 0), (0., "Off".to_string()));
    }
}

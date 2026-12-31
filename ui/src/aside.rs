// SPDX-License-Identifier: AGPL-3.0-or-later
//! The parameters scenes leave alone (`scenes.untouched`, one list for the whole Performance), as the Scene screen
//! lists them in three levels: every plugin, by part, with how many of its parameters are left alone; a plugin's
//! groups, the pages its parameters have; a group's parameters, a switch each. The first row of a plugin and of a
//! group switches all of it at once, and the plugins' list starts with the output levels of every plugin (the
//! parameters whose role is `level`). This is the data side: the rows, the panel and the list to send. scene.rs has
//! the cursor and the requests; the chain's "Scene controls..." opens it at one plugin.

use crate::grid::{self, FLAG_HIDDEN};
use crate::params::{after, editor_pages, editor_parameters};
use crate::{InfoLine, SettingData};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// A plugin's node and a parameter's id.
pub type Key = (u64, u64);

/// Which mix control of a part scenes leave alone (#317).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PartKind {
    Level,
    Sends,
}
impl PartKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Level => "level",
            Self::Sends => "sends",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "level" => Some(Self::Level),
            "sends" => Some(Self::Sends),
            _ => None,
        }
    }
}

/// A part's id and mix control kind.
pub type PartKey = (u64, PartKind);

const FLAG_AUTOMATABLE: u64 = 1 << 5;

#[derive(Clone, Debug, PartialEq)]
pub enum Level {
    Plugins,
    Part(u64),
    Plugin(u64),
    Group(u64, String),
}

/// What a press on a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Nothing,
    Open(Level),
    /// These parameters, called this, all left alone, or all recalled again when they already are.
    Switch(Vec<Key>, String),
    /// These part mix controls, called this, all left alone, or all recalled again when they already are.
    SwitchParts(Vec<PartKey>, String),
}

struct PartInfo {
    id: u64,
    name: String,
}

struct Plugin {
    node: u64,
    revision: u64,
    part_id: Option<u64>,
    part: String,
    name: String,
}

struct Param {
    key: Key,
    name: String,
    level: bool,
}

struct Group {
    name: String,
    params: Vec<Param>,
}

#[derive(Default)]
pub struct Aside {
    parts: Vec<PartInfo>,
    plugins: Vec<Plugin>,
    pub untouched: Vec<Key>,
    pub untouched_parts: Vec<PartKey>,
    /// Each plugin's groups, at the parameter revision they were read at.
    lists: HashMap<u64, (u64, Vec<Group>)>,
    /// The plugin whose `params.list` is out, and the revision it had: one at a time, as a large reply fills the engine's queue.
    asked: Option<(u64, u64)>,
}

/// A plugin's parameters that scenes can recall (automatable and not read only, the engine's rule), in the groups its
/// pages have. The ones it hides from its pages are recalled too: a group of their own, last.
fn groups(node: u64, list: &Value) -> Vec<Group> {
    let all = grid::parse(list);
    let hidden: Vec<grid::Param> = all.iter().filter(|p| p.flags & FLAG_HIDDEN != 0).cloned().collect();
    let shown = editor_parameters(all);
    let param = |p: &grid::Param| {
        let under = after(&p.module, 1);
        Param { key: (node, p.id.into()), name: if under.is_empty() { p.name.clone() } else { format!("{under} · {}", p.name) }, level: p.role == "level" }
    };
    let recalled = |p: &&grid::Param| p.flags & FLAG_AUTOMATABLE != 0 && !p.readonly();
    let mut groups: Vec<Group> = editor_pages(&shown).into_iter().map(|(name, at)| Group { name, params: at.iter().map(|&i| &shown[i]).filter(recalled).map(param).collect() }).collect();
    groups.push(Group { name: "Not on its pages".into(), params: hidden.iter().filter(recalled).map(param).collect() });
    groups.retain(|g| !g.params.is_empty());
    groups
}

impl Aside {
    pub fn graph(&mut self, graph: &Value) {
        self.untouched = graph["sceneUntouched"].as_array().into_iter().flatten().filter_map(|u| Some((u["node"].as_u64()?, u["param"].as_u64()?))).collect();
        self.untouched_parts = graph["sceneUntouchedParts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| Some((u["part"].as_u64()?, PartKind::from_name(u["kind"].as_str()?)?)))
            .collect();
        self.parts.clear();
        self.plugins.clear();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut order: Vec<(u64, Option<u64>, String)> = vec![];
        for p in graph["parts"].as_array().into_iter().flatten() {
            let part_id = p["id"].as_u64();
            let part_name = p["name"].as_str().unwrap_or_default().to_string();
            if let Some(id) = part_id {
                self.parts.push(PartInfo { id, name: part_name.clone() });
            }
            let mut nodes = vec![];
            crate::play::chain_nodes(&p["chain"], &p["splits"], 0, &mut nodes);
            order.extend(nodes.into_iter().map(|n| (n, part_id, part_name.clone())));
            // A split's own plugins follow its lanes: no scene touches them.
            seen.extend(p["splits"].as_array().into_iter().flatten().flat_map(|s| [s["splitter"].as_u64(), s["joiner"].as_u64()]).flatten());
        }
        let nodes: Vec<(u64, &Value)> = graph["nodes"].as_array().into_iter().flatten().filter_map(|n| Some((n["id"].as_u64()?, n))).collect();
        order.extend(nodes.iter().map(|(n, _)| (*n, None, String::new()))); // then the plugins outside every part
        let nodes: HashMap<u64, &Value> = nodes.into_iter().collect();
        for (node, part_id, part) in order {
            let Some(n) = nodes.get(&node).filter(|_| seen.insert(node)) else { continue };
            self.plugins.push(Plugin { node, revision: n["parameterRevision"].as_u64().unwrap_or(0), part_id, part, name: n["name"].as_str().unwrap_or_default().into() });
        }
        self.lists.retain(|n, _| self.plugins.iter().any(|p| p.node == *n));
    }

    /// Nothing read: the lists are asked for again.
    pub fn forget(&mut self) {
        self.lists.clear();
        self.asked = None;
    }

    /// The next plugin to ask the parameters of, for a list that starts at `root`; none while an answer is out.
    pub fn ask(&mut self, root: &Level) -> Option<u64> {
        if self.asked.is_some() {
            return None;
        }
        let p = self.plugins.iter().find(|p| self.wanted(p, root) && self.lists.get(&p.node).is_none_or(|l| l.0 != p.revision))?;
        self.asked = Some((p.node, p.revision));
        Some(p.node)
    }

    /// A `params.list` answered; a refused one (Null) has no parameters.
    pub fn listed(&mut self, node: u64, list: &Value) {
        if let Some((_, revision)) = self.asked.take_if(|a| a.0 == node) {
            self.lists.insert(node, (revision, groups(node, list)));
        }
    }

    fn wanted(&self, p: &Plugin, root: &Level) -> bool {
        match root {
            Level::Plugins => true,
            Level::Part(_) => false,
            Level::Plugin(n) | Level::Group(n, _) => p.node == *n,
        }
    }

    /// Whether everything a list that starts at `root` shows has been read once.
    pub fn ready(&self, root: &Level) -> bool {
        self.plugins.iter().filter(|p| self.wanted(p, root)).all(|p| self.lists.contains_key(&p.node))
    }

    fn groups_of(&self, node: u64) -> &[Group] {
        self.lists.get(&node).map_or(&[], |l| &l.1)
    }

    fn plugin_name(&self, node: u64) -> String {
        self.plugins.iter().find(|p| p.node == node).map(|p| p.name.clone()).unwrap_or_default()
    }

    fn part_name(&self, part: u64) -> String {
        self.parts.iter().find(|p| p.id == part).map(|p| p.name.clone()).unwrap_or_default()
    }

    /// The level is still there: its part or plugin in the graph, its group among the plugin's.
    pub fn has(&self, level: &Level) -> bool {
        match level {
            Level::Plugins => true,
            Level::Part(id) => self.parts.iter().any(|p| p.id == *id),
            Level::Plugin(n) => self.plugins.iter().any(|p| p.node == *n),
            Level::Group(n, g) => self.groups_of(*n).iter().any(|x| x.name == *g),
        }
    }

    /// The bar's path to a level, below "Parameters left alone".
    pub fn path(&self, level: &Level) -> Vec<String> {
        match level {
            Level::Plugins => vec![],
            Level::Part(id) => vec![self.part_name(*id), "Level & sends".into()],
            Level::Plugin(n) => vec![self.plugin_name(*n)],
            Level::Group(n, g) => vec![self.plugin_name(*n), g.clone()],
        }
    }

    /// The rows of a level, with what a press on each does.
    pub fn rows(&self, level: &Level) -> Vec<(SettingData, Act)> {
        let aside: HashSet<Key> = self.untouched.iter().copied().collect();
        let aside_parts: HashSet<PartKey> = self.untouched_parts.iter().copied().collect();
        let state = |keys: &[Key]| match keys.iter().filter(|k| aside.contains(k)).count() {
            0 => "Recalled".to_string(),
            n if n == keys.len() => "Left alone".to_string(),
            n => format!("{n} of {} left alone", keys.len()),
        };
        let part_state = |keys: &[PartKey]| match keys.iter().filter(|k| aside_parts.contains(k)).count() {
            0 => "Recalled".to_string(),
            n if n == keys.len() => "Left alone".to_string(),
            n => format!("{n} of {} left alone", keys.len()),
        };
        let switch = |label: &str, name: &str, keys: Vec<Key>| {
            let on = keys.iter().any(|k| !aside.contains(k));
            (SettingData { label: label.into(), value: state(&keys).into(), kind: 1, switch: true, on, fluid: true, ..Default::default() }, Act::Switch(keys, name.into()))
        };
        let part_switch = |label: &str, name: &str, keys: Vec<PartKey>| {
            let on = keys.iter().any(|k| !aside_parts.contains(k));
            (SettingData { label: label.into(), value: part_state(&keys).into(), kind: 1, switch: true, on, fluid: true, ..Default::default() }, Act::SwitchParts(keys, name.into()))
        };
        let open = |label: String, value: String, act: Act| (SettingData { label: label.into(), value: value.into(), kind: 3, fluid: true, ..Default::default() }, act);
        let keys = |groups: &[Group]| -> Vec<Key> { groups.iter().flat_map(|g| g.params.iter().map(|p| p.key)).collect() };
        let params = |g: &Group| -> Vec<_> { g.params.iter().map(|p| switch(&p.name, &p.name, vec![p.key])).collect() };
        let mut rows = vec![];
        match level {
            Level::Plugins => {
                let levels: Vec<Key> = self.plugins.iter().flat_map(|p| self.groups_of(p.node)).flat_map(|g| &g.params).filter(|p| p.level).map(|p| p.key).collect();
                if !levels.is_empty() {
                    rows.push(switch("Every plugin's output level", "Every plugin's output level", levels));
                }
                let plugin_row = |p: &Plugin| {
                    let label = if p.part.is_empty() { p.name.clone() } else { format!("{} › {}", p.part, p.name) };
                    let keys = keys(self.groups_of(p.node));
                    match keys.is_empty() {
                        true => open(label, "Nothing to recall".into(), Act::Nothing),
                        false => open(label, format!("{} ›", state(&keys)), Act::Open(Level::Plugin(p.node))),
                    }
                };
                for part in &self.parts {
                    let mix_keys = [(part.id, PartKind::Level), (part.id, PartKind::Sends)];
                    rows.push(open(
                        format!("{} › Level & sends", part.name),
                        format!("{} ›", part_state(&mix_keys)),
                        Act::Open(Level::Part(part.id)),
                    ));
                    for p in self.plugins.iter().filter(|p| p.part_id == Some(part.id)) {
                        rows.push(plugin_row(p));
                    }
                }
                for p in self.plugins.iter().filter(|p| p.part_id.is_none()) {
                    rows.push(plugin_row(p));
                }
            }
            Level::Part(part_id) => {
                let part_name = self.part_name(*part_id);
                rows.push(part_switch(
                    "Level & sends",
                    &format!("{part_name} › Level & sends"),
                    vec![(*part_id, PartKind::Level), (*part_id, PartKind::Sends)],
                ));
                rows.push(part_switch("Level & pan", &format!("{part_name} › Level & pan"), vec![(*part_id, PartKind::Level)]));
                rows.push(part_switch("Sends", &format!("{part_name} › Sends"), vec![(*part_id, PartKind::Sends)]));
            }
            Level::Plugin(node) => {
                let groups = self.groups_of(*node);
                if !groups.is_empty() {
                    rows.push(switch("All parameters", &format!("All of {}", self.plugin_name(*node)), keys(groups)));
                }
                match groups {
                    [one] => rows.extend(params(one)),
                    many => rows.extend(many.iter().map(|g| open(g.name.clone(), format!("{} ›", state(&keys(std::slice::from_ref(g)))), Act::Open(Level::Group(*node, g.name.clone()))))),
                }
            }
            Level::Group(node, name) => {
                if let Some(g) = self.groups_of(*node).iter().find(|g| g.name == *name) {
                    let all = format!("All of {name}");
                    rows.push(switch(&all, &all, keys(std::slice::from_ref(g))));
                    rows.extend(params(g));
                }
            }
        }
        rows
    }

    /// The panel: what is left alone, by part and plugin, by name; a whole plugin or group as one line.
    pub fn info(&self, root: &Level) -> Vec<InfoLine> {
        let head = |t: String| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { text: t.into(), ..Default::default() };
        if !self.has(root) {
            return vec![line("The plugin is gone".into())];
        }
        if !self.ready(root) {
            return vec![line("Reading the parameters...".into())];
        }
        let aside: HashSet<Key> = self.untouched.iter().copied().collect();
        let aside_parts: HashSet<PartKey> = self.untouched_parts.iter().copied().collect();
        let mut lines = vec![head("Every scene leaves alone".into())];
        for part in self.parts.iter().filter(|part| *root == Level::Plugins || *root == Level::Part(part.id)) {
            let has_level = aside_parts.contains(&(part.id, PartKind::Level));
            let has_sends = aside_parts.contains(&(part.id, PartKind::Sends));
            if has_level || has_sends {
                lines.push(head(format!("{} › Level & sends", part.name)));
                if has_level && has_sends {
                    lines.push(line("Level & sends".into()));
                } else if has_level {
                    lines.push(line("Level & pan".into()));
                } else {
                    lines.push(line("Sends".into()));
                }
            }
        }
        for p in self.plugins.iter().filter(|p| self.wanted(p, root)) {
            let groups = self.groups_of(p.node);
            let whole = |g: &Group| g.params.iter().all(|x| aside.contains(&x.key));
            if !groups.iter().any(|g| g.params.iter().any(|x| aside.contains(&x.key))) {
                continue;
            }
            lines.push(head(if p.part.is_empty() { p.name.clone() } else { format!("{} › {}", p.part, p.name) }));
            if groups.iter().all(whole) {
                lines.push(line("All parameters".into()));
                continue;
            }
            for g in groups {
                if whole(g) && g.params.len() > 1 {
                    lines.push(line(format!("All of {}", g.name)));
                } else {
                    lines.extend(g.params.iter().filter(|x| aside.contains(&x.key)).map(|x| line(if groups.len() > 1 { format!("{} · {}", g.name, x.name) } else { x.name.clone() })));
                }
            }
        }
        if lines.len() == 1 {
            lines.push(line("Nothing: they recall every parameter".into()));
        }
        lines
    }

    /// `keys` all left alone, or all recalled again when they already are; the others stay as they are. Whether they
    /// are left alone now.
    pub fn switch(&mut self, keys: &[Key]) -> bool {
        let had: HashSet<Key> = self.untouched.iter().copied().collect();
        let more: Vec<Key> = keys.iter().copied().filter(|k| !had.contains(k)).collect();
        if more.is_empty() {
            let back: HashSet<Key> = keys.iter().copied().collect();
            self.untouched.retain(|k| !back.contains(k));
            return false;
        }
        self.untouched.extend(more);
        true
    }

    /// `keys` all left alone, or all recalled again when they already are; the others stay as they are. Whether they
    /// are left alone now.
    pub fn switch_parts(&mut self, keys: &[PartKey]) -> bool {
        let had: HashSet<PartKey> = self.untouched_parts.iter().copied().collect();
        let more: Vec<PartKey> = keys.iter().copied().filter(|k| !had.contains(k)).collect();
        if more.is_empty() {
            let back: HashSet<PartKey> = keys.iter().copied().collect();
            self.untouched_parts.retain(|k| !back.contains(k));
            return false;
        }
        self.untouched_parts.extend(more);
        true
    }

    /// `scenes.untouched`'s parameter list.
    pub fn request(&self) -> Value {
        json!({"parameters": self.untouched.iter().map(|(node, param)| json!({"node": node, "param": param})).collect::<Vec<_>>()})
    }

    /// `scenes.untouched`'s part mix list.
    pub fn parts_request(&self) -> Value {
        json!({"parts": self.untouched_parts.iter().map(|(part, kind)| json!({"part": part, "kind": kind.name()})).collect::<Vec<_>>()})
    }
}

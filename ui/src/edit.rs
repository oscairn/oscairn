// SPDX-License-Identifier: AGPL-3.0-or-later
//! Part Edit's chain column (#531): the part's tiles in signal order (PART, its plugins, its sends,
//! "+ Add"), the one chosen, and whether the dial moves the column's cursor or the pane's. The pane
//! is the PART page (part/page.rs) or a plugin's page (params.rs); the shell switches it (shell/edit_glue.rs).

use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::time::Duration;

use crate::nav::{Cursor, UNIT};
use crate::{EditState, EditTile, Shell};

/// How often the meters are asked while Part Edit is shown: the Mixer's rate, the same `parts.meters`.
pub const METER_INTERVAL: Duration = crate::mixer::METER_INTERVAL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Part = 0,
    Instrument = 1,
    Effect = 2,
    Other = 3,
    Send = 4,
    Add = 5,
    /// A zone's header, over its plugins: the cursor passes it.
    Zone = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// It plays (or, off an engine that reports no `offMode`, it may still be ringing out).
    Plays = 0,
    /// Off, and what reached it passes around it (`offMode` `bypassTrails` or `bypassNoTrails`).
    Bypassed = 1,
    /// Off, and nothing passes (`offMode` `silent`).
    Silent = 2,
    /// PART while the part's power is off: all its plugins are.
    Asleep = 3,
}

/// What the engine says a plugin does while off: `graph.get`'s `offMode` (`bypassTrails`, `bypassNoTrails` or
/// `silent`, issue #477). An engine before that field (main) sends none: what reached an off plugin passes
/// around it in a part's chain (docs/control-protocol.md, `graph.enable`), so it is drawn bypassed.
fn look(node: &Value) -> Look {
    if node["enabled"] != false {
        return Look::Plays;
    }
    match node["offMode"].as_str() {
        Some("silent") => Look::Silent,
        _ => Look::Bypassed,
    }
}

/// Whether a node carries audio: any audio input or output port with a channel (`graph.get`'s `audioInputs` and
/// `audioOutputs`). A MIDI effect has neither, so its tile has no level bars.
fn audio(node: &Value) -> bool {
    ["audioInputs", "audioOutputs"].iter().any(|key| node[key].as_array().is_some_and(|ports| ports.iter().any(|p| p["channels"].as_u64().unwrap_or(0) > 0)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// The plugin's node (0 for PART, a send and Add).
    pub node: u64,
    pub name: String,
    pub kind: Kind,
    pub look: Look,
    /// The lane of a split the tile is in, "" in the part's own chain.
    pub branch: String,
    /// The group the tile is in, "" in none.
    pub group: String,
    /// The chain the plugin is in: its split and lane (0, 0 in the part's own), its place there, and how many
    /// entries that chain has (a split is one entry), as `parts.move` counts them.
    pub split: u64,
    pub lane: usize,
    pub index: usize,
    pub count: usize,
    /// Whether the tile carries audio: its level bars are the part's meter's, one per channel; a MIDI effect
    /// carries none (owner, 2026-12-13).
    pub audio: bool,
    /// Its row in the column, and its place and width across it (0 to 1): the two lanes of a split share rows.
    pub row: usize,
    pub x: f32,
    pub w: f32,
    /// Its side audio inputs, which nothing feeds until a source is chosen (#830): empty on a tile without any.
    pub sidechains: Vec<Side>,
}

/// A side audio input of a plugin: a port besides its main one (a compressor's key, a vocoder's modulator).
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub port: u64,
    pub name: String,
    pub channels: u64,
}

/// The ports of `graph.get`'s `audioInputs` without CLAP's main flag (bit 0). Where no port says it is the main one, the first is.
fn sidechains(node: &Value) -> Vec<Side> {
    let ports = node["audioInputs"].as_array().map(Vec::as_slice).unwrap_or_default();
    let is_main = |p: &Value| p["flags"].as_u64().unwrap_or(0) & 1 != 0;
    let main = ports.iter().position(is_main).unwrap_or(0);
    ports
        .iter()
        .enumerate()
        .filter(|(i, p)| *i != main && !is_main(p) && p["channels"].as_u64().unwrap_or(0) > 0)
        .map(|(_, p)| Side { port: p["id"].as_u64().unwrap_or(0), name: p["name"].as_str().unwrap_or_default().into(), channels: p["channels"].as_u64().unwrap_or(0) })
        .collect()
}

/// A wire that brings a source to a side input: from node and port, and its channel pairs (none: the engine's own rule).
type Tap = (u64, u64, Vec<(u64, u64)>);

/// The channel pairs from channels `from..from + count` of a port of `of` to a side input of `to` channels: none where the
/// engine pairs the whole port itself, one channel to every channel, else channel by channel as far as both go.
fn taps(from: u64, count: u64, of: u64, to: u64) -> Vec<(u64, u64)> {
    if count == of && (of == to || (of == 1 && to == 2) || (of == 2 && to == 1)) {
        return vec![];
    }
    if count == 1 {
        return (0..to).map(|c| (from, c)).collect();
    }
    (0..count.min(to)).map(|c| (from + c, c)).collect()
}

impl Tile {
    /// A tile that is not a plugin: PART, a zone's header, a send or Add.
    fn plain(name: String, kind: Kind, row: usize) -> Tile {
        Tile { node: 0, name, kind, look: Look::Plays, branch: String::new(), group: String::new(), split: 0, lane: 0, index: 0, count: 0, audio: matches!(kind, Kind::Part | Kind::Send), row, x: 0., w: 1., sidechains: vec![] }
    }

    /// A plugin tile: a plugin moves, PART, a send and Add never do.
    pub fn moves(&self) -> bool {
        matches!(self.kind, Kind::Instrument | Kind::Effect | Kind::Other)
    }
}

/// The split that makes the part's zones (#531): the first of its own chain that copies the notes to lanes with an
/// instrument, with no instrument before it. Any other split divides a sound already made.
pub fn zone_split<'a>(graph: &Value, part: &'a Value) -> Option<&'a Value> {
    for e in part["chain"].as_array()? {
        match e.as_u64() {
            Some(n) if instrument_name(graph, &[n]).is_some() => return None,
            Some(_) => {}
            None => {
                let split = part["splits"].as_array()?.iter().find(|s| s["id"] == e["split"])?;
                let zones = split["kind"].as_str().unwrap_or("copy") == "copy" && split["lanes"].as_array()?.iter().any(|l| instrument_name(graph, &nodes_of(part, &l["chain"])).is_some());
                return zones.then_some(split);
            }
        }
    }
    None
}

fn nodes_of(part: &Value, chain: &Value) -> Vec<u64> {
    let mut flat = Vec::new();
    crate::play::chain_nodes(chain, &part["splits"], 0, &mut flat);
    flat
}

fn node_of(graph: &Value, id: u64) -> Option<&Value> {
    graph["nodes"].as_array()?.iter().find(|n| n["id"].as_u64() == Some(id))
}

fn instrument_name(graph: &Value, nodes: &[u64]) -> Option<String> {
    nodes.iter().filter_map(|n| node_of(graph, *n)).find(|n| crate::play::is_instrument(n)).map(|n| n["name"].as_str().unwrap_or_default().to_string())
}

/// What a zone is called after its number: its first instrument.
pub fn lane_name(graph: &Value, part: &Value, lane: &Value) -> String {
    instrument_name(graph, &nodes_of(part, &lane["chain"])).unwrap_or_else(|| "Empty".into())
}

/// The part's power is off (#531): it has an instrument, and every plugin of it is off.
pub fn asleep(graph: &Value, part: &Value) -> bool {
    let nodes = nodes_of(part, &part["chain"]);
    instrument_name(graph, &nodes).is_some() && nodes.iter().filter_map(|n| node_of(graph, *n)).all(|n| n["enabled"] == false)
}

/// The key a new zone of a split starts at, as the zones see it: C4 as played, else an octave above where the highest zone
/// starts. None when the highest zone has no room for it.
fn zone_start(graph: &Value, part: &Value) -> Option<i64> {
    let transpose = part["input"]["zones"][0]["transpose"].as_i64().unwrap_or(0);
    let lanes = zone_split(graph, part).and_then(|s| s["lanes"].as_array()).map(Vec::as_slice).unwrap_or_default();
    let (low, high) = lanes.iter().map(crate::chain::keys_of).max_by_key(|k| k.0).unwrap_or((0, 127));
    let start = crate::part::sounding(60, transpose).max(low + 12);
    (start <= high).then_some(start)
}

/// The part's tiles in signal order. Each zone's plugins are under its header; the two lanes of another split are side by
/// side, on the same rows.
pub fn tiles(graph: &Value, part: u32) -> Vec<Tile> {
    let parts = graph["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(p) = parts.iter().find(|p| p["id"].as_u64() == Some(part as u64)) else { return vec![] };
    let power = if asleep(graph, p) { Look::Asleep } else { Look::Plays };
    let mut walk = Walk { graph, part: p, zones: zone_split(graph, p).filter(|s| s["lanes"].as_array().is_some_and(|l| l.len() > 1)).and_then(|s| s["id"].as_u64()), row: 1, out: vec![Tile { look: power, ..Tile::plain("PART".into(), Kind::Part, 0) }] };
    walk.chain(&p["chain"], Lane { branch: String::new(), split: 0, lane: 0, depth: 0, x: 0., w: 1. });
    let Walk { mut row, mut out, .. } = walk;
    for s in p["sends"].as_array().into_iter().flatten() {
        let bus = parts.iter().find(|b| b["id"] == s["bus"]).and_then(|b| b["name"].as_str()).unwrap_or("a bus");
        out.push(Tile::plain(format!("Send to {bus}"), Kind::Send, row));
        row += 1;
    }
    out.push(Tile::plain("+ Add".into(), Kind::Add, row));
    out
}

/// The walk down a part's chain: the split that makes its zones, the row reached and the tiles so far.
struct Walk<'a> {
    graph: &'a Value,
    part: &'a Value,
    zones: Option<u64>,
    row: usize,
    out: Vec<Tile>,
}

/// Where the walk is: the lane's name ("" in the part's own chain), its split and place in it, how deep, and the share of
/// the column's width it has.
struct Lane {
    branch: String,
    split: u64,
    lane: usize,
    depth: usize,
    x: f32,
    w: f32,
}

impl Walk<'_> {
    fn chain(&mut self, chain: &Value, at: Lane) {
        let entries = chain.as_array().map(Vec::as_slice).unwrap_or_default();
        for (index, e) in entries.iter().enumerate() {
            if let Some(n) = e.as_u64() {
                let Some(node) = node_of(self.graph, n) else { continue };
                let kind = match crate::parts::role_of(node) {
                    "Instrument" => Kind::Instrument,
                    "Effect" => Kind::Effect,
                    _ => Kind::Other,
                };
                let name = node["name"].as_str().unwrap_or("a plugin").into();
                self.out.push(Tile { node: n, name, kind, look: look(node), branch: at.branch.clone(), group: self.group_of(e), split: at.split, lane: at.lane, index, count: entries.len(), audio: audio(node), row: self.row, x: at.x, w: at.w, sidechains: sidechains(node) });
                self.row += 1;
            } else if let Some(s) = self.part["splits"].as_array().and_then(|s| s.iter().find(|s| s["id"] == e["split"])).filter(|_| at.depth < 8) {
                self.split(s, &at);
            }
        }
    }

    fn group_of(&self, entry: &Value) -> String {
        let groups = self.part["groups"].as_array().map(Vec::as_slice).unwrap_or_default();
        groups.iter().find(|g| g["entries"].as_array().is_some_and(|l| l.contains(entry))).map(|g| g["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Group").to_string()).unwrap_or_default()
    }

    fn split(&mut self, s: &Value, at: &Lane) {
        let lanes = s["lanes"].as_array().map(Vec::as_slice).unwrap_or_default();
        let id = s["id"].as_u64().unwrap_or(0);
        let zones = self.zones == Some(id);
        // shortcut: three lanes or more, and a split inside a lane drawn at half width, are listed in order: the column has
        // room for two tiles across.
        let beside = !zones && lanes.len() == 2 && at.w == 1.;
        let (top, mut foot) = (self.row, self.row);
        for (k, lane) in lanes.iter().enumerate() {
            let word = if zones { "Zone" } else { "Lane" };
            let branch = if at.branch.is_empty() { format!("{word} {}", k + 1) } else { format!("{}.{}", at.branch, k + 1) };
            if zones {
                let name = format!("{} {}", k + 1, lane_name(self.graph, self.part, lane));
                self.out.push(Tile::plain(name, Kind::Zone, self.row));
                self.row += 1;
            }
            if beside {
                self.row = top;
            }
            let (x, w) = if beside { (k as f32 / 2., 0.5) } else { (at.x, at.w) };
            self.chain(&lane["chain"], Lane { branch, split: id, lane: k, depth: at.depth + 1, x, w });
            foot = foot.max(self.row);
        }
        self.row = foot;
    }
}

/// Part Edit's own action on the top bar: Routing. (No part switcher: the owner, 2026-12-13, switches parts from Play or the Parts list.)

#[derive(Default)]
pub struct Column {
    pub part: u32,
    pub tiles: Vec<Tile>,
    pub at: usize,
    /// The dial and buttons work in the pane (the editor), not the column.
    pub pane: bool,
    /// The plugin chosen before the cursor went to "+ Add" (0: PART or a send): an effect goes after it.
    pub last: u64,
    /// What "+ Add" just added (a node, else a send's tile name): chosen once the graph has it.
    pub want: Option<(u64, String)>,
    /// The part's recent peaks per channel as `parts.meters` gave them, on the Mixer's -60..+6 dB scale: the
    /// tiles that carry audio show them, a bar each (the first channel and the loudest of the rest, as Play's strips).
    pub peaks: Vec<f32>,
    /// The column's view over its tiles. Its own cursor stays none (`at` is the tile chosen), so a finger may scroll
    /// the chosen tile out of view.
    scroll: Cursor,
    /// The next `show` brings the chosen tile whole into view.
    follow: bool,
    /// The standalone's one plugin (RFC 0048 step 11): no "+ Add", so nothing else joins it.
    pub pinned: bool,
    /// Which nodes have a CLAP plugin window of their own, as `window.info` reported (#1020).
    windows: HashMap<u64, bool>,
    /// This is a computer, not a device: plugins' own windows are offered (#1020).
    windows_offered: bool,
}

/// The actions Part Edit puts on the top bar (#531, #830, #1020).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarTool {
    Routing,
    MoveUp,
    MoveDown,
    Sidechain,
    OpenWindow,
    Remove,
}

/// What a choice of the "+ Add" menu adds.
#[derive(Clone, Debug, PartialEq)]
pub enum Add {
    /// Open the universal plugin picker (#1010) to insert a plugin after (or before) a node; node 0: at the end of the part's chain.
    PickPlugin { node: u64, after: bool, kind: crate::library::PluginKind, title: String },
    /// Open the universal plugin picker (Instruments) to add a zone (#531): from this key up (as the zones see keys),
    /// those below it left to the others; None, a layer over every key. The part's chain becomes zone 1 when it has none yet.
    PickZone { from: Option<i64>, title: String },
    /// A send to a bus.
    Send(u64),
    /// A side input's source (#830): the wires it had taken out, then those of the source put in (`wires.connect`'s parameters).
    Sidechain { disconnect: Vec<u64>, connect: Vec<Value> },
}

impl Column {
    /// The part's tiles, without "+ Add" when pinned.
    fn tiles_of(&self, graph: &Value) -> Vec<Tile> {
        let mut tiles = tiles(graph, self.part);
        tiles.retain(|t| !self.pinned || t.kind != Kind::Add);
        tiles
    }

    /// The profile is a computer's: offer each plugin's own CLAP window when `window.info` says it has one (#1020).
    pub fn offer_windows(&mut self, offered: bool) {
        self.windows_offered = offered;
    }

    /// Record whether `node` has a CLAP plugin window of its own (`window.info` `available`, #1020).
    pub fn set_window(&mut self, node: u64, available: bool) {
        self.windows.insert(node, available);
    }

    /// Forget cached window availability for a removed node.
    pub fn forget_window(&mut self, node: u64) {
        self.windows.remove(&node);
    }

    /// The part's column with the tile of `node` chosen (PART when none or not found).
    pub fn open(&mut self, part: u32, graph: &Value, node: Option<u64>) {
        self.part = part;
        self.last = 0;
        self.tiles = self.tiles_of(graph);
        // Another part's levels are not this one's: the bars wait for its meters.
        self.peaks.clear();
        self.windows.clear();
        self.choose_node(node);
    }

    pub fn choose_node(&mut self, node: Option<u64>) {
        self.at = node.and_then(|n| self.tiles.iter().position(|t| t.node == n && n != 0)).unwrap_or(0);
        self.follow = true;
    }

    /// The graph read again: the tiles anew, the same plugin kept chosen when it is still there (by its name where a
    /// Performance loaded gave it a new node).
    /// Whether what "+ Add" added is there now and chosen.
    pub fn graph(&mut self, graph: &Value) -> bool {
        let (was, was_row) = (self.chosen().cloned(), self.chosen_row());
        self.tiles = self.tiles_of(graph);
        let named = |t: &Tile, w: &Tile| t.kind == w.kind && t.name == w.name;
        self.at = was
            .and_then(|w| {
                let same = self.tiles.iter().position(|t| (t.node != 0 && t.node == w.node) || (t.node == 0 && named(t, &w)));
                same.or_else(|| self.tiles.iter().position(|t| w.node != 0 && named(t, &w)))
            })
            .unwrap_or(0);
        let wanted = self.want.as_ref().and_then(|(n, name)| self.tiles.iter().position(|t| if *n != 0 { t.node == *n } else { t.name == *name }));
        if let Some(i) = wanted {
            self.at = i;
            self.want = None;
        }
        // A graph read again leaves a scrolled view alone, unless the chosen tile moved.
        self.follow |= self.chosen_row() != was_row;
        wanted.is_some()
    }

    /// The dial and buttons move the column's cursor (a part is open and the pane does not have them).
    pub fn has_focus(&self) -> bool {
        !self.pane && !self.tiles.is_empty()
    }

    /// The chosen tile is the column's first stop: moving up leaves for the bar.
    pub fn at_top(&self) -> bool {
        self.tiles.iter().position(|t| t.kind != Kind::Zone).is_none_or(|first| self.at <= first)
    }

    pub fn chosen(&self) -> Option<&Tile> {
        self.tiles.get(self.at)
    }

    /// The bar's own actions: Routing, then Move up and Move down for the chosen plugin (#531), grayed at the ends
    /// of its chain and on PART, a send and "+ Add"; Sidechain for a plugin with a side input (#830); Open plugin
    /// window on desktop when `window.info` reports a CLAP GUI, and Remove for any removable plugin (#1020).
    fn bar(&self) -> Vec<(BarTool, crate::topbar::Tool)> {
        use crate::topbar::Tool;
        let t = self.chosen().filter(|t| t.moves());
        let mut tools = vec![
            (BarTool::Routing, Tool::new("Routing")),
            (BarTool::MoveUp, Tool { enabled: t.is_some_and(|t| t.index > 0), ..Tool::new("Move up") }),
            (BarTool::MoveDown, Tool { enabled: t.is_some_and(|t| t.index + 1 < t.count), ..Tool::new("Move down") }),
        ];
        if t.is_some_and(|t| !t.sidechains.is_empty()) {
            tools.push((BarTool::Sidechain, Tool::new("Sidechain")));
        }
        if self.windows_offered && t.is_some_and(|t| self.windows.get(&t.node).copied().unwrap_or(false)) {
            tools.push((BarTool::OpenWindow, Tool::new("Open plugin window")));
        }
        if !self.pinned && t.is_some() {
            tools.push((BarTool::Remove, Tool::new("Remove")));
        }
        tools
    }

    pub fn bar_tools(&self) -> Vec<crate::topbar::Tool> {
        self.bar().into_iter().map(|t| t.1).collect()
    }

    pub fn tool_at(&self, i: usize) -> Option<BarTool> {
        self.bar().get(i).map(|t| t.0)
    }

    /// The plugin node to select after removing the currently chosen plugin: the next plugin in the column, else the
    /// previous one, else None (which falls back to PART).
    pub fn next_after_remove(&self) -> Option<u64> {
        let cur = self.chosen().filter(|t| t.moves())?;
        let after = self.tiles.iter().skip(self.at + 1).find(|t| t.moves() && t.node != cur.node);
        let before = self.tiles.iter().take(self.at).rev().find(|t| t.moves() && t.node != cur.node);
        after.or(before).map(|t| t.node)
    }

    /// `parts.move` for the chosen plugin one place up or down its chain, as the chain screen sends it (with the
    /// split and lane when it is in one); None at the ends and for a tile that does not move.
    pub fn move_params(&self, down: bool) -> Option<Value> {
        let t = self.chosen().filter(|t| t.moves())?;
        let to = if down { t.index + 1 } else { t.index.checked_sub(1)? };
        if to >= t.count {
            return None;
        }
        let mut params = json!({"part": self.part, "from": t.index, "to": to});
        if t.split != 0 {
            params["split"] = json!(t.split);
            params["lane"] = json!(t.lane);
        }
        Some(params)
    }

    /// The chosen plugin's state, said at the top of its pane: bypassed passes what reaches it, silent passes
    /// nothing. (Whether the tile is red.)
    pub fn off_note(&self) -> (&'static str, bool) {
        match self.chosen().map(|t| t.look) {
            Some(Look::Bypassed) => ("Bypassed · passes through", false),
            Some(Look::Silent) => ("Off · silent", true),
            Some(Look::Asleep) => ("Off · plugins asleep", false),
            _ => ("", false),
        }
    }

    /// The cursor moved by `by` tiles, a zone's header not one of them, held at the ends; whether it moved.
    pub fn step(&mut self, by: i32) -> bool {
        let stops: Vec<usize> = (0..self.tiles.len()).filter(|i| self.tiles[*i].kind != Kind::Zone).collect();
        let at = stops.iter().position(|i| *i == self.at).unwrap_or(0);
        let to = (at as i64 + by as i64).clamp(0, stops.len().saturating_sub(1) as i64) as usize;
        self.go(stops.get(to).copied().unwrap_or(0))
    }

    /// The cursor to tile `to`, the plugin it leaves remembered for "+ Add"; whether it moved.
    pub fn go(&mut self, to: usize) -> bool {
        if let Some(t) = self.chosen().filter(|t| !matches!(t.kind, Kind::Add | Kind::Send)) {
            self.last = t.node;
        }
        self.follow = true;
        std::mem::replace(&mut self.at, to) != to
    }

    /// The "+ Add" menu (#531, #1010): Instrument on empty notes parts, Effect after the plugin chosen last (else at the
    /// chain's end), MIDI effect before the instrument, Zone (Split or Layer), and Send to a bus not sent to yet. Plugin
    /// choices open the universal searchable plugin picker pre-filtered to the matching kind.
    pub fn add_menu(&self, graph: &Value) -> (Vec<crate::menu::Item>, Vec<Add>) {
        use crate::library::PluginKind;
        use crate::menu::Item;
        let mut adds = Vec::new();
        let parts = graph["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let me = parts.iter().find(|p| p["id"].as_u64() == Some(self.part as u64));
        let name = |n: u64| self.tiles.iter().find(|t| t.node == n && n != 0).map(|t| t.name.clone());
        let mut items = Vec::new();
        // A new/empty notes Part with no instrument yet needs an Instrument choice at the top of "+ Add" (#1008, #1010).
        let has_instrument = self.tiles.iter().any(|t| t.kind == Kind::Instrument);
        if me.is_some_and(|p| p["input"]["kind"] == "notes") && !has_instrument {
            adds.push(Add::PickPlugin { node: 0, after: false, kind: PluginKind::Instrument, title: "Instrument".into() });
            items.push(Item::choice("Instrument", adds.len() - 1));
        }
        let effect = match name(self.last) {
            Some(n) => format!("Effect after {n}"),
            None => "Effect at the end".into(),
        };
        let node = if name(self.last).is_some() { self.last } else { 0 };
        adds.push(Add::PickPlugin { node, after: true, kind: PluginKind::Effect, title: effect.clone() });
        items.push(Item::choice(effect, adds.len() - 1));
        if let Some(i) = self.tiles.iter().find(|t| t.kind == Kind::Instrument) {
            let title = format!("MIDI effect before {}", i.name);
            adds.push(Add::PickPlugin { node: i.node, after: false, kind: PluginKind::MidiEffect, title: title.clone() });
            items.push(Item::choice(title, adds.len() - 1));
        }
        // Zones: the part has some, or its instrument is in its own chain with no split before it, so the chain can be zone 1.
        let zoned = |p: &Value| zone_split(graph, p).map_or_else(|| p["chain"].as_array().is_some_and(|c| instrument_name(graph, &c.iter().map_while(Value::as_u64).collect::<Vec<_>>()).is_some()), |s| s["lanes"].as_array().is_some_and(|l| l.len() < 16));
        if let Some(p) = me.filter(|p| p["input"]["kind"] == "notes" && zoned(p)) {
            let mut ways = Vec::new();
            if let Some(from) = zone_start(graph, p) {
                let key = crate::play::note_name(crate::part::played(from, p["input"]["zones"][0]["transpose"].as_i64().unwrap_or(0)));
                let title = format!("Split at {key}");
                adds.push(Add::PickZone { from: Some(from), title: title.clone() });
                ways.push(Item::choice(title, adds.len() - 1));
            }
            adds.push(Add::PickZone { from: None, title: "Layer".into() });
            ways.push(Item::choice("Layer", adds.len() - 1));
            items.push(Item::sub("Zone", ways));
        }
        let sent = |bus: &Value| me.and_then(|p| p["sends"].as_array()).is_some_and(|s| s.iter().any(|s| s["bus"] == *bus));
        let buses: Vec<Item> = parts
            .iter()
            .filter(|p| p["input"]["kind"] == "bus" && p["id"].as_u64() != Some(self.part as u64) && !sent(&p["id"]))
            .filter_map(|p| {
                adds.push(Add::Send(p["id"].as_u64()?));
                Some(Item::choice(p["name"].as_str().unwrap_or("a bus"), adds.len() - 1))
            })
            .collect();
        if buses.is_empty() {
            items.push(Item::choice("Send (no bus to send to)", usize::MAX).off());
        } else {
            items.push(Item::sub("Send", buses));
        }
        (items, adds)
    }

    /// The Sidechain menu (#830): what feeds the chosen plugin's side input, one of None, the device's audio inputs (each
    /// pair, and each channel for a microphone on one jack) and the other parts and buses before their faders; a submenu per
    /// input when the plugin has several. The choice is wires as Routing makes them, saved with the Performance. What the
    /// plugin itself feeds is left out: the engine refuses a loop. A source made elsewhere shows as it is.
    pub fn sidechain_menu(&self, graph: &Value) -> (Vec<crate::menu::Item>, Vec<Add>) {
        use crate::menu::Item;
        let mut adds = Vec::new();
        let Some(t) = self.chosen() else { return (vec![], adds) };
        let mut menus: Vec<(String, Vec<Item>)> = t.sidechains.iter().map(|s| (s.name.clone(), self.sources(graph, t.node, s, &mut adds))).collect();
        if menus.len() == 1 {
            return (menus.remove(0).1, adds);
        }
        let named = |i: usize, name: String| if name.is_empty() { format!("Sidechain {}", i + 1) } else { name };
        (menus.into_iter().enumerate().map(|(i, (name, items))| Item::sub(named(i, name), items)).collect(), adds)
    }

    fn sources(&self, graph: &Value, node: u64, side: &Side, adds: &mut Vec<Add>) -> Vec<crate::menu::Item> {
        use crate::menu::Item;
        use crate::wires::GRAPH_INPUT;
        let list = |key: &str| graph[key].as_array().map(Vec::as_slice).unwrap_or_default();
        let wires: Vec<&Value> = list("wires").iter().filter(|w| w["kind"] != "notes").collect();
        let id = |w: &Value, key: &str| w[key].as_u64().unwrap_or(0);
        // What the plugin feeds, notes and all, itself included.
        let mut fed = vec![node];
        let mut i = 0;
        while let Some(&from) = fed.get(i) {
            for to in list("wires").iter().filter(|w| id(w, "from") == from).map(|w| id(w, "to")) {
                if !fed.contains(&to) {
                    fed.push(to);
                }
            }
            i += 1;
        }
        let mut sources: Vec<(String, Vec<Tap>)> = vec![("None".into(), vec![])];
        for p in list("audioInputs") {
            let (port, of) = (id(p, "id"), id(p, "channels"));
            let name = p["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Audio in");
            for first in (0..of).step_by(2) {
                let pair = (of - first).min(2);
                if pair == 2 && (side.channels > 1 || of == 2) {
                    let label = if of == 2 { name.to_string() } else { format!("{name} {}-{}", first + 1, first + 2) };
                    sources.push((label, vec![(GRAPH_INPUT, port, taps(first, 2, of, side.channels))]));
                }
                for c in first..first + pair {
                    let label = if of == 1 { name.to_string() } else { format!("{name} {}", c + 1) };
                    sources.push((label, vec![(GRAPH_INPUT, port, taps(c, 1, of, side.channels))]));
                }
            }
        }
        for p in list("parts").iter().filter(|p| p["id"].as_u64() != Some(self.part as u64)) {
            // Where the part's sound leaves its chain, before its fader: the wires the fader is on.
            let mut ends: Vec<Tap> = vec![];
            for w in wires.iter().filter(|w| w["owner"] == "part" && w["part"] == p["id"] && w["fader"] == true) {
                let (from, port) = (id(w, "from"), id(w, "fromPort"));
                let of = list("nodes").iter().find(|n| id(n, "id") == from).and_then(|n| n["audioOutputs"].as_array()).and_then(|o| o.iter().find(|o| id(o, "id") == port)).map_or(0, |o| id(o, "channels"));
                let tap = (from, port, taps(0, of, of, side.channels));
                if of > 0 && !ends.contains(&tap) {
                    ends.push(tap);
                }
            }
            if !ends.is_empty() && !ends.iter().any(|(from, ..)| fed.contains(from)) {
                sources.push((p["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("A part").into(), ends));
            }
        }
        // What feeds it now: the source all of whose wires, and no others, are there.
        let now: Vec<&Value> = wires.into_iter().filter(|w| w["owner"] != "part" && id(w, "to") == node && id(w, "toPort") == side.port).collect();
        let tap = |w: &Value| -> Tap { (id(w, "from"), id(w, "fromPort"), w["channels"].as_array().into_iter().flatten().filter_map(|c| Some((c[0].as_u64()?, c[1].as_u64()?))).collect()) };
        let on = sources.iter().position(|(_, taps)| taps.len() == now.len() && now.iter().all(|w| taps.contains(&tap(w))));
        let disconnect: Vec<u64> = now.iter().map(|w| id(w, "id")).collect();
        let mut items = Vec::new();
        for (i, (label, taps)) in sources.into_iter().enumerate() {
            let connect = taps.into_iter().map(|(from, port, pairs)| {
                let mut wire = json!({"kind": "audio", "from": from, "to": node, "fromPort": port, "toPort": side.port});
                if !pairs.is_empty() {
                    wire["channels"] = json!(pairs);
                }
                wire
            });
            // The one it has already changes nothing.
            adds.push(if on == Some(i) { Add::Sidechain { disconnect: vec![], connect: vec![] } } else { Add::Sidechain { disconnect: disconnect.clone(), connect: connect.collect() } });
            items.push(Item::ticked(label, adds.len() - 1, on == Some(i)));
        }
        if on.is_none() {
            // Made on the Routing screen, or its input is not on this device.
            let mut from: Vec<&str> = now
                .iter()
                .map(|w| match id(w, "from") {
                    GRAPH_INPUT if w["connected"] == false => "An audio input that is not there",
                    GRAPH_INPUT => "Audio inputs",
                    n => list("nodes").iter().find(|x| id(x, "id") == n).and_then(|x| x["name"].as_str()).unwrap_or("a plugin"),
                })
                .collect();
            from.dedup();
            items.insert(1, Item { tick: Some(true), ..Item::choice(from.join(", "), usize::MAX).off() });
        }
        items
    }

    /// "Part N · name": N the part's place in the Performance.
    pub fn title(&self, graph: &Value) -> String {
        let parts = graph["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let at = parts.iter().position(|p| p["id"].as_u64() == Some(self.part as u64));
        let name = at.and_then(|i| parts[i]["name"].as_str()).unwrap_or_default();
        match at {
            Some(i) if !name.is_empty() => format!("Part {} · {name}", i + 1),
            Some(i) => format!("Part {}", i + 1),
            None => "Part".into(),
        }
    }

    /// `parts.meters`: the part's channels' recent peaks for the tiles' level bars: the first channel's, then the
    /// loudest of the rest (as Play's strips).
    pub fn meters(&mut self, result: &Value) -> bool {
        let peaks: Vec<f32> = result["meters"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["part"].as_u64() == Some(self.part as u64))
            .and_then(|m| m["channels"].as_array())
            .map(|channels| {
                let c: Vec<f64> = channels.iter().filter_map(Value::as_f64).collect();
                match c.as_slice() {
                    [] => vec![],
                    [a] => vec![crate::mixer::meter(*a)],
                    [a, rest @ ..] => vec![crate::mixer::meter(*a), crate::mixer::meter(rest.iter().copied().fold(0., f64::max))],
                }
            })
            .unwrap_or_default();
        // The same peaks are not a change: nothing at rest costs a frame.
        if peaks == self.peaks {
            return false;
        }
        self.peaks = peaks;
        true
    }

    /// The level bars of `t`: the part's peaks, one per channel, on a tile that carries audio; none on a tile
    /// that carries none (a MIDI effect's).
    pub fn bars(&self, t: &Tile) -> Vec<f32> {
        if t.audio { self.peaks.clone() } else { Vec::new() }
    }

    /// The dial goes to the pane, or comes back to the column with the chosen tile in view.
    pub fn focus(&mut self, pane: bool) {
        self.pane = pane;
        self.follow |= !pane;
    }

    /// The rows of the column: the two lanes of a split share theirs.
    fn rows(&self) -> usize {
        self.tiles.last().map_or(0, |t| t.row + 1)
    }

    fn chosen_row(&self) -> usize {
        self.chosen().map_or(0, |t| t.row)
    }

    /// The tile on row `row`, `x` across the column (0 to 1).
    pub fn tile_at(&self, row: i32, x: f32) -> Option<usize> {
        self.tiles.iter().position(|t| t.row as i32 == row && x >= t.x && x < t.x + t.w)
    }

    /// The view at `offset` (thousandths of a row), held between the ends: the bar or a finger; nothing is chosen.
    pub fn scroll_to(&mut self, offset: i32) {
        self.scroll = self.scroll.scrolled(offset.max(0) as usize);
    }

    pub fn show(&mut self, ui: &Shell) {
        let state = ui.global::<EditState>();
        let view = state.get_rows_view().max(0) as usize;
        self.follow |= view != self.scroll.view;
        self.scroll = self.scroll.fitted(self.rows(), view / UNIT, view);
        if std::mem::take(&mut self.follow) {
            self.scroll = self.scroll.to(self.chosen_row()).clear();
        }
        state.set_rows(self.rows() as i32);
        state.set_offset(self.scroll.offset() as i32);
        let rows: Vec<EditTile> = self.tiles.iter().map(|t| EditTile {
            // Beside the other lane there is no room for the lane's name; under a header it is said already.
            name: match (t.w < 1. || t.branch.is_empty() || t.branch.starts_with("Zone ") && !t.branch.contains('.'), t.group.is_empty() || t.w < 1.) {
                (true, true) => t.name.clone(),
                (true, false) => format!("{} · {}", t.group, t.name),
                (false, _) => format!("⑂ {} · {}", t.branch, t.name),
            }
            .into(),
            kind: t.kind as i32,
            look: t.look as i32,
            failed: false,
            indent: !(t.branch.is_empty() && t.group.is_empty()) && t.w == 1.,
            row: t.row as i32,
            x: t.x,
            w: t.w,
            peaks: ModelRc::new(VecModel::from(self.bars(t))),
        }).collect();
        // Tiles as they were but for their level bars: the bars' values written into their own rows, so a meter tick
        // repaints the bars and not the column (#733).
        let model = state.get_tiles();
        let bars_only = model.row_count() == rows.len()
            && rows.iter().enumerate().all(|(i, r)| {
                model.row_data(i).is_some_and(|old| old.peaks.row_count() == r.peaks.row_count() && EditTile { peaks: old.peaks.clone(), ..r.clone() } == old)
            });
        if bars_only {
            for (i, r) in rows.iter().enumerate() {
                let old = model.row_data(i).map(|t| t.peaks).unwrap_or_default();
                for (k, peak) in r.peaks.iter().enumerate() {
                    if old.row_data(k) != Some(peak) {
                        old.set_row_data(k, peak);
                    }
                }
            }
        } else {
            state.set_tiles(ModelRc::new(VecModel::from(rows)));
        }
        state.set_chosen(self.at as i32);
        state.set_column_focus(!self.pane);
        let (note, red) = self.off_note();
        state.set_off_note(note.into());
        state.set_off_red(red);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn graph() -> Value {
        json!({
            "parts": [
                {"id": 1, "name": "Organ", "chain": [10, 11, {"split": 5}], "splits": [{"id": 5, "kind": "copy", "lanes": [{"chain": [12]}, {"chain": [13]}]}], "sends": [{"bus": 2, "level": 0.5}]},
                {"id": 2, "name": "Reverb", "input": {"kind": "bus"}, "chain": []},
            ],
            "nodes": [
                {"id": 10, "name": "B3", "audioOutputs": [{"channels": 2}], "noteInputs": 1},
                {"id": 11, "name": "Drive", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}], "enabled": false},
                {"id": 12, "name": "Delay", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}]},
                {"id": 13, "name": "Chorus", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}]},
            ]
        })
    }

    #[test]
    fn the_column_lists_part_plugins_lanes_sends_and_add_in_signal_order() {
        let t = tiles(&graph(), 1);
        let names: Vec<(&str, Kind, Look, &str)> = t.iter().map(|t| (t.name.as_str(), t.kind, t.look, t.branch.as_str())).collect();
        assert_eq!(
            names,
            [("PART", Kind::Part, Look::Plays, ""), ("B3", Kind::Instrument, Look::Plays, ""), ("Drive", Kind::Effect, Look::Bypassed, ""), ("Delay", Kind::Effect, Look::Plays, "Lane 1"), ("Chorus", Kind::Effect, Look::Plays, "Lane 2"), ("Send to Reverb", Kind::Send, Look::Plays, ""), ("+ Add", Kind::Add, Look::Plays, "")]
        );
    }

    // A tile's level bars are the part's meters, one per channel (owner, 2026-12-13): a MIDI effect's tile, with no
    // audio, has none; the first channel and the loudest of the rest are its two bars (as Play's strips), and another
    // part's meters are not this part's.
    #[test]
    fn the_tiles_bars_are_the_parts_meters_one_per_channel() {
        let g = json!({
            "parts": [
                {"id": 1, "name": "Organ", "chain": [9, 10, 11], "sends": [{"bus": 2, "level": 0.5}]},
                {"id": 2, "name": "Reverb", "input": {"kind": "bus"}, "chain": []},
            ],
            "nodes": [
                {"id": 9, "name": "Arp", "noteInputs": 1, "noteOutputs": 1},
                {"id": 10, "name": "B3", "audioOutputs": [{"channels": 2}], "noteInputs": 1},
                {"id": 11, "name": "Drive", "audioInputs": [{"channels": 2}], "audioOutputs": [{"channels": 2}]},
            ]
        });
        let mut c = Column::default();
        c.open(1, &g, None);
        c.meters(&json!({"meters": [{"part": 1, "channels": [0.5, 0.25]}]}));
        let bars: Vec<(&str, Vec<f32>)> = c.tiles.iter().map(|t| (t.name.as_str(), c.bars(t))).collect();
        let stereo_of = |a: f64, b: f64| vec![crate::mixer::meter(a), crate::mixer::meter(b)];
        let stereo = stereo_of(0.5, 0.25);
        assert_eq!(bars, [("PART", stereo.clone()), ("Arp", vec![]), ("B3", stereo.clone()), ("Drive", stereo.clone()), ("Send to Reverb", stereo.clone()), ("+ Add", vec![])]);
        c.meters(&json!({"meters": [{"part": 1, "channels": [0.5]}]}));
        assert_eq!(c.bars(&c.tiles[0]), vec![crate::mixer::meter(0.5)], "a mono part has one bar");
        c.meters(&json!({"meters": [{"part": 1, "channels": [0.5, 0.25, 0.75, 0.25]}]}));
        assert_eq!(c.bars(&c.tiles[0]), stereo_of(0.5, 0.75), "the first channel and the loudest of the rest, as Play's strips");
        c.meters(&json!({"meters": [{"part": 1, "channels": []}]}));
        assert!(c.bars(&c.tiles[0]).is_empty(), "no channels, no bars");
        c.meters(&json!({"meters": [{"part": 2, "channels": [1.0]}]}));
        assert!(c.bars(&c.tiles[0]).is_empty(), "another part's meters are not this part's");
    }

    #[test]
    fn the_column_keeps_its_plugin_chosen() {
        let mut c = Column::default();
        c.open(1, &graph(), Some(12));
        assert_eq!(c.chosen().map(|t| t.name.as_str()), Some("Delay"));
        let mut g = graph();
        g["parts"][0]["chain"] = json!([11, 10, {"split": 5}]);
        c.graph(&g);
        assert_eq!(c.chosen().map(|t| t.name.as_str()), Some("Delay"), "the same plugin stays chosen when the chain changes");
        assert_eq!(c.title(&g), "Part 1 · Organ");
        assert!(!c.step(-9) || c.at == 0);
        assert_eq!(c.at, 0);
    }

    #[test]
    fn a_move_is_sent_where_the_plugin_sits() {
        let mut c = Column::default();
        c.open(1, &graph(), Some(11));
        assert_eq!(c.move_params(true), Some(json!({"part": 1, "from": 1, "to": 2})), "past the split, as the chain screen moves it");
        assert_eq!(c.move_params(false), Some(json!({"part": 1, "from": 1, "to": 0})));
        c.choose_node(Some(10));
        assert_eq!(c.move_params(false), None, "the first plugin cannot move up");
        c.choose_node(None);
        assert_eq!(c.move_params(true), None, "PART never moves");
        c.choose_node(Some(12));
        assert_eq!(c.move_params(false), None, "alone in its lane, Delay cannot move");
        let lane = json!({
            "parts": [{"id": 1, "name": "P", "chain": [{"split": 5}], "splits": [{"id": 5, "kind": "copy", "lanes": [{"chain": [12, 13]}, {"chain": [14]}]}]}],
            "nodes": [{"id": 12, "name": "Delay"}, {"id": 13, "name": "Chorus"}, {"id": 14, "name": "Hall"}],
        });
        c.open(1, &lane, Some(12));
        assert_eq!(c.move_params(true), Some(json!({"part": 1, "from": 0, "to": 1, "split": 5, "lane": 0})), "inside its lane");
    }

    #[test]
    fn empty_notes_part_offers_instrument_first_in_add_menu() {
        let g = json!({
            "parts": [{"id": 1, "name": "Part 2", "input": {"kind": "notes"}, "chain": []}],
            "nodes": [],
        });
        let mut c = Column::default();
        c.open(1, &g, None);
        let (items, adds) = c.add_menu(&g);
        assert_eq!(items[0].label, "Instrument", "empty notes part offers Instrument first (#1008)");
        assert_eq!(items[1].label, "Effect at the end");
        assert!(matches!(&adds[0], Add::PickPlugin { node: 0, after: false, kind: crate::library::PluginKind::Instrument, .. }));
    }
}

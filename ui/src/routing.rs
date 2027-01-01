// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Routing page: the routing page of the JUCE Edit view (hosts/standalone/PartsView.cpp,
//! `routingShown`), on the shell. The real graph as boxes in columns by signal flow (wires.rs lays it
//! out, the same points are what is drawn), fitted to the space above a panel for what is chosen: a
//! plugin's or a part's words, what it connects to, each source's level into it. Parts are boxes with
//! their plugins as chips (collapsed) or frames holding them (expanded); wires are drawn in the theme's
//! wire colors (audio, notes, disabled, draining, unconnected), an audio wire as a line per channel, with
//! Meters on in the color of the level it carries; a plugin's lane to a control or a parameter is a line
//! in the control color.
//!
//! Without touch the cursor is a focus border: the left knob moves over the boxes (the frames, parts,
//! plugins and ends, then the controls, in columns from the left), the right knob over the panel's cells,
//! the dial over the buttons under the header, then the boxes, then the panel (or the pane last touched
//! by a knob); a press on a box chooses it (again: lets go of it), on a panel cell does what it says: a
//! button, a toggle, a slider or the wire channel, which the dial then changes (a press or Cancel ends
//! it). The connections are menus (menu.rs). Cancel ends a change, drops the cursor, then goes back.
//!
//! Requests: `graph.get` (asked by the shell), `wires.meters` every 50 ms with Meters on, `params.list`
//! (the parameters a lane can drive, and the names a lane row says), `window.info` (a plugin's own view
//! is not in this shell yet), and the edits, each followed by `graph.commit` as the JUCE setters commit:
//! `graph.connect`, `wires.disconnect`, `wires.mix`, `wires.enable`, `wires.zones`, `graph.enable`,
//! `graph.add`, `graph.remove`, `graph.map`'s undoing `graph.unmap`, `controls.add`, `controls.source`,
//! `controls.targets` and `controls.set` (a lane to a control or a parameter).

use crate::controls::{Kind as TargetKind, Target};
use crate::menu::Item;
use crate::nav::Action;
use crate::scan::Plugin;
use crate::setlist::update;
use crate::wires::{self, BoxKind, Graph, Layout, Metrics, PortKind, Pt, WireState, GRAPH_INPUT, GRAPH_OUTPUT, NOTES_PORT};
use crate::{PanelCellData, PanelRowData, RoutingBox, RoutingLink, RoutingPort, RoutingState, RoutingWire, Shell, Theme};
use serde_json::{json, Value};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// How often the wires' peaks are asked with Meters on (the JUCE view's timer, 50 ms).
pub const METER_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Any edit: its refusal is said.
    Edit,
    Meters,
    /// session.status, asked as the page opens: the plugins that failed.
    Status,
    /// params.list of a node.
    List(u64),
    /// window.info of a node.
    Window(u64),
    /// graph.add of a plugin outside the parts: its node comes back, and is committed.
    Add,
    /// graph.add of a plugin being spliced into an existing wire (#1012).
    SpliceAdd,
    /// wires.splice for the newly added plugin node id (#1012): commits on success, removes the node on error.
    SpliceWire(u64),
    /// controls.add for a lane that has no control yet: its number comes back.
    LaneAdd(u64),
}

pub type Out = (Request, &'static str, Value);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// Back to the Parts list.
    Back,
    /// A part's Part screen.
    OpenPart(u32),
    /// Part Edit of this part on this plugin's editor.
    EditNode(u32, u64),
    /// The playing keyboard for this input (empty: the built-in keys).
    Keys(String),
    /// The Controls page (a control's pill was chosen).
    Controls,
    /// Open the universal plugin picker (#1010) to add a plugin outside the parts.
    AddPlugin,
    /// Open the universal plugin picker (#1010) to splice a plugin into an existing wire (#1012).
    InsertPluginOnWire(u64, bool),
}

/// What a button, toggle or slider of the panel does.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    None,
    OpenPart(u64),
    EditNode(u64, u64),
    ToggleExpand(u64),
    /// Enter tap/encoder wiring-target mode from the selected box's port (or open a port menu if multiple).
    Connect,
    /// Open a menu of wires touching the selected box or part so every wire action is reachable without touch (#1012).
    Wires,
    ConnectLane,
    Keys,
    Power(u64, bool),
    Remove(u64, u64),
    Window(u64),
    DisconnectLane(u64, u64),
    WireOn(u64),
    WireLevel(u64),
    WireMute(u64),
    WireSolo(u64),
    WireChannel(u64),
    WireAudioChannels(u64),
    InsertPluginOnWire(u64),
    Disconnect(u64),
    /// Toggle an extra output port between Mirror Main and Independent (#1032).
    ToggleOutputMirror(u64, bool),
    /// Reroute all Parts/wires on an unavailable output port to an available port (#1032).
    RouteOutputTo(u64, u64),
}

#[derive(Clone, Debug, PartialEq)]
struct PCell {
    act: Act,
    kind: i32,
    label: String,
    on: bool,
    value: f32,
    width: f32,
    enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PRow {
    kind: i32,
    text: String,
    cells: Vec<PCell>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick {
    /// A box of the cursor's order: frame, part or plugin, or a control.
    Frame(usize),
    Box(usize),
    Control(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    /// The nth of the order.
    Canvas(usize),
    /// A compatible target port in wiring-target mode (index into `layout.ports`).
    Port(usize),
    /// A cell of a row of the whole panel.
    Panel(usize, usize),
    /// A zoom button: 0 Zoom in, 1 Zoom out, 2 Fit.
    Zoom(usize),
}

/// Active pointer drag from a port jack.
#[derive(Clone, Debug)]
struct DragWire {
    from_port: usize,
    start: (f64, f64),
    pos: (f64, f64),
    moved: bool,
    hovered: Option<usize>,
}

/// A wire splice waiting for `graph.add` to return the new plugin's node id.
#[derive(Clone, Debug)]
struct PendingSplice {
    wire_id: u64,
}

/// What a choice of the menu that is open means.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    LaneControl(u64, u64, u64),
    LaneParam(u64, u64, u64, u64),
    SelectWire(u64),
    ConnectPort { part: u64, node: u64, port: u64, is_input: bool, notes: bool },
    /// `+ Add → Plugin…` opens the universal plugin picker.
    AddPlugin,
    /// `+ Add → MIDI Input…` reveals a device-specific MIDI input block (#1031).
    AddMidiInput(Vec<Value>),
    /// `+ Add → Audio Output…` reveals a hidden extra output port (switching from Mirror Main if needed, #1032).
    AddAudioOutput(u64, bool),
}

/// A lane's wiring waiting for the control it made.
#[derive(Clone, Debug, PartialEq)]
enum LaneOp {
    Control { node: u64, lane: u64 },
    Param { node: u64, lane: u64, to: u64, param: u64 },
}

/// One parameter of a plugin as `params.list` gives it: what a lane's menu and rows say.
#[derive(Clone, Debug, PartialEq)]
struct Param {
    id: u64,
    name: String,
    flags: u64,
}

const READONLY: u64 = 1 << 3;
const HIDDEN: u64 = 1 << 2;

/// The shown form of a box, in plain types, so a row of the window is set only when it changed.
#[derive(Clone, Debug, PartialEq, Default)]
struct PBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    name: String,
    detail: String,
    chips: Vec<String>,
    bright: bool,
    chosen: bool,
    off: bool,
    failed: bool,
    badge: bool,
    tint: i32,
    cursor: bool,
    part: bool,
    chevron: i32,
    unavailable: bool,
}

impl PBox {
    fn slint(&self) -> RoutingBox {
        RoutingBox {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
            name: self.name.as_str().into(),
            detail: self.detail.as_str().into(),
            chips: ModelRc::new(VecModel::from(self.chips.iter().map(|c| SharedString::from(c.as_str())).collect::<Vec<_>>())),
            bright: self.bright,
            chosen: self.chosen,
            off: self.off,
            failed: self.failed,
            badge: self.badge,
            tint: self.tint,
            cursor: self.cursor,
            part: self.part,
            chevron: self.chevron,
            unavailable: self.unavailable,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PWire {
    commands: String,
    color: Color,
    width: f32,
    alpha: f32,
    mono_badge: bool,
    label: String,
    mid: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
struct PPort {
    x: f32,
    y: f32,
    is_input: bool,
    kind: i32,
    active: bool,
    target: bool,
    hovered: bool,
    cursor: bool,
    bright: bool,
    label: String,
}

impl PPort {
    fn slint(&self) -> RoutingPort {
        RoutingPort {
            x: self.x,
            y: self.y,
            is_input: self.is_input,
            kind: self.kind,
            active: self.active,
            target: self.target,
            hovered: self.hovered,
            cursor: self.cursor,
            bright: self.bright,
            label: self.label.as_str().into(),
        }
    }
}

/// Short inline port label shown inside the box edge ONLY when 2+ ports of the same kind sit on one side.
fn short_port_label(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("sidechain") || trimmed.eq_ignore_ascii_case("side chain") {
        return "SC".into();
    }
    if trimmed.len() <= 8 {
        trimmed.to_string()
    } else {
        trimmed.chars().take(8).collect()
    }
}

/// Sample a wire's cubic bezier polyline in screen pixels for hit-testing and midpoint calculation.
fn sample_wire(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut curve = vec![];
    for (i, w) in points.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let mid = (a.0 + b.0) / 2.;
        for s in if i == 0 { 0 } else { 1 }..=12 {
            let (t, u) = (f64::from(s) / 12., 1. - f64::from(s) / 12.);
            curve.push((
                u * u * u * a.0 + 3. * u * u * t * mid + 3. * u * t * t * mid + t * t * t * b.0,
                u * u * u * a.1 + 3. * u * u * t * a.1 + 3. * u * t * t * b.1 + t * t * t * b.1,
            ));
        }
    }
    curve
}

/// Shortest Euclidean distance from point `p` to line segment `a..b`.
fn dist_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-9 {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0., 1.);
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

fn dist_to_polyline(p: (f64, f64), poly: &[(f64, f64)]) -> f64 {
    poly.windows(2).map(|w| dist_to_segment(p, w[0], w[1])).fold(f64::INFINITY, f64::min)
}

fn polyline_midpoint(poly: &[(f64, f64)]) -> (f64, f64) {
    if poly.is_empty() {
        return (0., 0.);
    }
    poly[poly.len() / 2]
}

#[derive(Clone, Debug, PartialEq)]
struct PLink {
    commands: String,
    width: f32,
    alpha: f32,
    dot: (f32, f32),
}

/// Changes `model` to `now`, a row set only where it differs from `last`.
fn sync<P: PartialEq + Clone, S: Clone + 'static>(model: &VecModel<S>, last: &mut Vec<P>, now: Vec<P>, make: impl Fn(&P) -> S) {
    for (i, p) in now.iter().enumerate() {
        if i >= model.row_count() {
            model.push(make(p));
        } else if last.get(i) != Some(p) {
            model.set_row_data(i, make(p));
        }
    }
    while model.row_count() > now.len() {
        model.remove(model.row_count() - 1);
    }
    *last = now;
}

/// Where a view `room` long in a canvas scrolled to `pan` has to move to hold the stretch `at` to `at + len` with
/// `margin` to spare: where it is when it holds it, else the least move (to the stretch's start when it is longer).
fn follow(pan: f64, at: f64, len: f64, room: f64, margin: f64) -> f64 {
    if len + 2. * margin >= room || at - margin < pan {
        at - margin
    } else if at + len + margin > pan + room {
        at + len + margin - room
    } else {
        pan
    }
}

/// A wire's id, where it leaves and where it enters in the canvas's pixels, and how many lines it is.
#[cfg(test)]
pub type WireEnds = (u64, (f64, f64), (f64, f64), usize);

fn two(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn num(x: f64, y: f64) -> String {
    format!("{} {}", two(x), two(y))
}

/// A wire's lines as path commands in the canvas's pixels: one cubic per pair of points with its control
/// points at their middle in x (the JUCE drawing), once for a single line; for a bus a line per channel
/// side by side, each the same curve moved along its normals, and dashed when `dash` says so.
fn wire_commands(points: &[(f64, f64)], lines: usize, pitch: f64, dash: Option<(f64, f64)>) -> String {
    if points.len() < 2 {
        return String::new();
    }
    if lines <= 1 && dash.is_none() {
        let mut s = format!("M {}", num(points[0].0, points[0].1));
        for w in points.windows(2) {
            let (a, b) = (w[0], w[1]);
            let mid = (a.0 + b.0) / 2.;
            s += &format!(" C {} {} {}", num(mid, a.1), num(mid, b.1), num(b.0, b.1));
        }
        return s;
    }
    // Sampled: the same curve, a point every 1/24th of each segment.
    let mut curve: Vec<(f64, f64)> = vec![];
    for (i, w) in points.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let mid = (a.0 + b.0) / 2.;
        for s in if i == 0 { 0 } else { 1 }..=24 {
            let (t, u) = (f64::from(s) / 24., 1. - f64::from(s) / 24.);
            curve.push((u * u * u * a.0 + 3. * u * u * t * mid + 3. * u * t * t * mid + t * t * t * b.0, u * u * u * a.1 + 3. * u * u * t * a.1 + 3. * u * t * t * b.1 + t * t * t * b.1));
        }
    }
    let mut out = String::new();
    for k in 0..lines.max(1) {
        let offset = (k as f64 - (lines.max(1) as f64 - 1.) / 2.) * pitch;
        let moved: Vec<(f64, f64)> = (0..curve.len())
            .map(|i| {
                let (p, q) = (curve[i.saturating_sub(1)], curve[(i + 1).min(curve.len() - 1)]);
                let (dx, dy) = (q.0 - p.0, q.1 - p.1);
                let len = dx.hypot(dy).max(1e-9);
                (curve[i].0 - dy / len * offset, curve[i].1 + dx / len * offset)
            })
            .collect();
        match dash {
            None => {
                out += &format!("M {}", num(moved[0].0, moved[0].1));
                for p in &moved[1..] {
                    out += &format!(" L {}", num(p.0, p.1));
                }
            }
            Some((on, off)) => {
                // Along the curve: `on` drawn, `off` skipped, by length.
                let (mut drawing, mut left) = (true, on);
                out += &format!("M {}", num(moved[0].0, moved[0].1));
                for w in moved.windows(2) {
                    let (mut p, q) = (w[0], w[1]);
                    let mut length = (q.0 - p.0).hypot(q.1 - p.1);
                    while length > 0. {
                        let step = left.min(length);
                        let at = if length > 0. { step / length } else { 1. };
                        let next = (p.0 + (q.0 - p.0) * at, p.1 + (q.1 - p.1) * at);
                        if drawing {
                            out += &format!(" L {}", num(next.0, next.1));
                        }
                        length -= step;
                        left -= step;
                        p = next;
                        if left <= 1e-9 {
                            drawing = !drawing;
                            left = if drawing { on } else { off };
                            if drawing {
                                out += &format!(" M {}", num(p.0, p.1));
                            }
                        }
                        if length <= 1e-9 {
                            break;
                        }
                    }
                }
            }
        }
        out.push(' ');
    }
    out.trim_end().to_string()
}

/// A control line's corners rounded by `radius`: straight runs, each turn a quadratic round the corner.
fn rounded(points: &[(f64, f64)], radius: f64) -> String {
    let Some(first) = points.first() else { return String::new() };
    let mut s = format!("M {}", num(first.0, first.1));
    for i in 1..points.len() {
        let c = points[i];
        if i + 1 == points.len() {
            s += &format!(" L {}", num(c.0, c.1));
            break;
        }
        let (p, n) = (points[i - 1], points[i + 1]);
        let (d1, d2) = ((p.0 - c.0).hypot(p.1 - c.1), (n.0 - c.0).hypot(n.1 - c.1));
        let (r1, r2) = (radius.min(d1 / 2.), radius.min(d2 / 2.));
        let a = (c.0 + (p.0 - c.0) / d1.max(1e-9) * r1, c.1 + (p.1 - c.1) / d1.max(1e-9) * r1);
        let b = (c.0 + (n.0 - c.0) / d2.max(1e-9) * r2, c.1 + (n.1 - c.1) / d2.max(1e-9) * r2);
        s += &format!(" L {} Q {} {}", num(a.0, a.1), num(c.0, c.1), num(b.0, b.1));
    }
    s
}

/// The MIDI channel the zones take: 1 to 16, 0 any, -1 more than one (the JUCE `zoneChannel`).
pub fn zone_channel(zones: &[Value]) -> i64 {
    let mask = |z: &Value| z["channels"].as_u64().unwrap_or(65535);
    let first = zones.first().map_or(65535, mask);
    if zones.iter().any(|z| mask(z) != first) {
        -1
    } else if first == 65535 {
        0
    } else if first.is_power_of_two() && first < 65536 {
        first.trailing_zeros() as i64 + 1
    } else {
        -1
    }
}

/// Zones with every channel mask set to `channel` (0 any), identical ones one, and a zone left passing
/// everything gone (the JUCE `zoneChannels`).
pub fn set_zone_channel(zones: &[Value], channel: i64) -> Vec<Value> {
    let mask = if channel == 0 { 65535 } else { 1u64 << (channel - 1) };
    let default = json!({"keys": [0, 127], "velocities": [0, 1], "channels": 65535, "transpose": 0, "curve": 1, "fixedVelocity": 0});
    let mut zones = zones.to_vec();
    if zones.is_empty() && channel != 0 {
        zones.push(default.clone());
    }
    for z in &mut zones {
        z["channels"] = json!(mask);
    }
    let mut kept: Vec<Value> = vec![];
    for z in zones {
        if !kept.contains(&z) {
            kept.push(z);
        }
    }
    if channel == 0 && kept.len() == 1 && kept[0] == default {
        kept.clear();
    }
    kept
}

pub struct Screen {
    ui: slint::Weak<Shell>,
    json: Value,
    g: Graph,
    /// Parts shown as boxes (the user's choice, kept in the JUCE app's routing-view.txt), except those in `expanded`.
    collapsed: bool,
    expanded: BTreeSet<u64>,
    /// Extra audio output ports (`id > 0`) explicitly revealed via `+ Add → Audio Output…` (#1032).
    shown_outputs: BTreeSet<u64>,
    /// Connected MIDI inputs from `session.status` `midiInputs` (#1031).
    midi_inputs: Vec<Value>,
    /// Device-specific MIDI input blocks explicitly revealed via `+ Add → MIDI Input…` (#1031).
    shown_midi: Vec<Vec<Value>>,
    meters_on: bool,
    /// Show modulation/control links and control pills (off by default, #1012).
    mod_on: bool,
    peaks: HashMap<u64, f64>,
    /// What is chosen: a plugin or an end (its node and port), a part, or a wire.
    routed: Option<(u64, u64)>,
    routed_part: u64,
    selected_wire: Option<u64>,
    /// Tap/encoder wiring-target mode: index into `layout.ports` of the starting port.
    wiring_from: Option<usize>,
    /// Active mouse/touch drag from a port jack.
    drag: Option<DragWire>,
    /// Pending wire splice waiting for `graph.add` to return the new node id.
    pending_splice: Option<PendingSplice>,
    /// Sampled screen-space polylines for wire hit-testing.
    wire_hit_paths: Vec<(u64, Vec<(f64, f64)>)>,
    layout: Layout,
    /// The layout as it was drawn: its scale and where it starts in the canvas (centered when it is smaller).
    scale: f64,
    /// The user's zoom over the theme's scale: Fit sets it to 1, Zoom in and out step it by a fifth.
    zoom: f64,
    origin: (f64, f64),
    /// The place of the order the view last followed: the view moves to a place the cursor reaches, once.
    followed: Option<usize>,
    /// Where the cursor can go on the canvas, in order, and what each place is.
    order: Vec<Pick>,
    stop: Option<Stop>,
    /// The pane the dial moves: 0 the canvas, 1 the panel.
    touched: u8,
    editing: bool,
    panel_first: usize,
    said: String,
    failures: Vec<(u64, String, String)>,
    windows: HashMap<u64, bool>,
    params: HashMap<u64, Vec<Param>>,
    asked: Vec<u64>,
    plugins: Vec<Plugin>,
    scanning: bool,
    keys_offered: bool,
    /// A computer's profile: plugins' own windows are offered.
    windows_offered: bool,
    choices: Vec<Choice>,
    ready_menu: Option<(String, Vec<Item>)>,
    /// The lane menu waits for the parameters of every plugin it lists.
    waiting_lane: Option<u64>,
    /// A finger on the slider of this wire's level.
    held: Option<u64>,
    frames: Rc<VecModel<RoutingBox>>,
    boxes: Rc<VecModel<RoutingBox>>,
    ports: Rc<VecModel<RoutingPort>>,
    controls: Rc<VecModel<RoutingBox>>,
    wires: Rc<VecModel<RoutingWire>>,
    links: Rc<VecModel<RoutingLink>>,
    panel: Rc<VecModel<PanelRowData>>,
    last_frames: Vec<PBox>,
    last_boxes: Vec<PBox>,
    last_ports: Vec<PPort>,
    last_controls: Vec<PBox>,
    last_wires: Vec<PWire>,
    last_links: Vec<PLink>,
    last_panel: Vec<(PRow, Option<usize>)>,
    last_editing: bool,
    /// The layout is laid out again: the graph, or what is expanded, changed.
    dirty: bool,
    frame_ids: Vec<usize>,
    box_ids: Vec<usize>,
    /// Lane wirings waiting for the control that was made for them.
    pending: HashMap<u64, LaneOp>,
    /// Requests for the shell to send.
    pub out: Vec<Out>,
}

impl Screen {
    pub fn new(window: &Shell) -> Screen {
        let s = Screen {
            ui: window.as_weak(),
            json: Value::Null,
            g: Graph::default(),
            collapsed: true,
            expanded: BTreeSet::new(),
            shown_outputs: BTreeSet::new(),
            midi_inputs: vec![],
            shown_midi: vec![],
            meters_on: false,
            mod_on: false,
            peaks: HashMap::new(),
            routed: None,
            routed_part: 0,
            selected_wire: None,
            wiring_from: None,
            drag: None,
            pending_splice: None,
            wire_hit_paths: vec![],
            layout: Layout::default(),
            scale: 1.,
            zoom: 1.,
            origin: (0., 0.),
            followed: None,
            order: vec![],
            stop: None,
            touched: 0,
            editing: false,
            panel_first: 0,
            said: String::new(),
            failures: vec![],
            windows: HashMap::new(),
            params: HashMap::new(),
            asked: vec![],
            plugins: vec![],
            scanning: true,
            keys_offered: false,
            windows_offered: false,
            choices: vec![],
            ready_menu: None,
            waiting_lane: None,
            held: None,
            frames: Rc::new(VecModel::default()),
            boxes: Rc::new(VecModel::default()),
            ports: Rc::new(VecModel::default()),
            controls: Rc::new(VecModel::default()),
            wires: Rc::new(VecModel::default()),
            links: Rc::new(VecModel::default()),
            panel: Rc::new(VecModel::default()),
            last_frames: vec![],
            last_boxes: vec![],
            last_ports: vec![],
            last_controls: vec![],
            last_wires: vec![],
            last_links: vec![],
            last_panel: vec![],
            last_editing: false,
            dirty: true,
            frame_ids: vec![],
            box_ids: vec![],
            pending: HashMap::new(),
            out: vec![],
        };
        let state = window.global::<RoutingState>();
        state.set_frames(ModelRc::from(s.frames.clone()));
        state.set_boxes(ModelRc::from(s.boxes.clone()));
        state.set_ports(ModelRc::from(s.ports.clone()));
        state.set_controls(ModelRc::from(s.controls.clone()));
        state.set_wires(ModelRc::from(s.wires.clone()));
        state.set_links(ModelRc::from(s.links.clone()));
        state.set_panel(ModelRc::from(s.panel.clone()));
        s
    }

    /// Whether parts are shown collapsed: the user's choice, read when the shell starts.
    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed;
        self.expanded.clear();
        self.dirty = true;
    }

    /// The profile offers the on-screen keyboard: the keys and MIDI's panel has a button for it.
    pub fn offer_windows(&mut self, offered: bool) {
        self.windows_offered = offered;
    }

    pub fn offer_keyboard(&mut self, offered: bool) {
        self.keys_offered = offered;
    }

    /// The plugins there are to add outside the parts: the scanner's answer.
    pub fn plugins(&mut self, found: Vec<Plugin>) {
        self.plugins = crate::scan::choices(found);
        self.scanning = false;
    }

    /// Whether Meters is on, for the shell's timer.
    pub fn metering(&self) -> bool {
        self.meters_on
    }

    /// A shared node (the Parts list's row) opens here with that plugin chosen.
    pub fn choose_node(&mut self, node: u64) {
        self.routed = Some((node, 0));
        self.routed_part = 0;
        self.selected_wire = None;
        self.wiring_from = None;
        self.drag = None;
        self.stop = None;
    }

    /// Opened from the Parts list's button: nothing chosen.
    pub fn opened(&mut self) {
        self.routed = None;
        self.routed_part = 0;
        self.selected_wire = None;
        self.wiring_from = None;
        self.drag = None;
        self.stop = None;
        self.editing = false;
        self.panel_first = 0;
        self.shown_outputs.clear();
        self.shown_midi.clear();
    }

    /// graph.get: the graph again, what is chosen kept while it is still there.
    pub fn graph(&mut self, graph: &Value) {
        self.json = graph.clone();
        self.g = Graph::read(graph);
        self.shown_outputs.retain(|id| self.g.outputs.iter().any(|p| p.id == *id && !p.mirror_main));
        self.dirty = true;
        if let Some((node, port)) = self.routed {
            let there = if node == GRAPH_INPUT || node == GRAPH_OUTPUT { self.routing_nodes().find(node, port).is_some() } else { self.g.node(node).is_some() };
            if !there {
                self.routed = None;
            }
        }
        if self.routed_part != 0 && !self.g.parts.iter().any(|p| p.id == self.routed_part) {
            self.routed_part = 0;
        }
        if let Some(wid) = self.selected_wire {
            if !self.g.wires.iter().any(|w| w.id == wid) {
                self.selected_wire = None;
            }
        }
        self.wiring_from = None;
        self.drag = None;
        self.expanded.retain(|p| self.g.parts.iter().any(|x| x.id == *p));
        let ids: Vec<u64> = self.g.nodes.iter().map(|n| n.id).collect();
        self.params.retain(|n, _| ids.contains(n));
        self.ask_lane_names();
        self.show();
    }

    /// session.status: the plugin that failed (outlined in danger) and connected `midiInputs` (#1031).
    pub fn status(&mut self, status: &Value) {
        let mut changed = false;
        if let Some(list) = status["failures"].as_array() {
            let failures: Vec<(u64, String, String)> = list.iter().map(|f| (f["node"].as_u64().unwrap_or(0), f["name"].as_str().unwrap_or_default().into(), f["reason"].as_str().unwrap_or_default().into())).collect();
            if failures != self.failures {
                self.failures = failures;
                changed = true;
            }
        }
        if let Some(list) = status["midiInputs"].as_array() {
            if *list != self.midi_inputs {
                self.midi_inputs = list.clone();
                self.dirty = true;
                changed = true;
            }
        }
        if changed {
            self.show();
        }
    }

    /// wires.meters: each audio wire's recent peak.
    pub fn meters(&mut self, result: &Value) {
        self.peaks.clear();
        for m in result["meters"].as_array().into_iter().flatten() {
            if let (Some(w), Some(p)) = (m["wire"].as_u64(), m["peak"].as_f64()) {
                self.peaks.insert(w, p);
            }
        }
        self.show();
    }

    /// The nodes whose parameter names a lane's row says, asked once each.
    fn ask_lane_names(&mut self) {
        let Some((node, _)) = self.routed.filter(|(n, _)| *n != GRAPH_INPUT && *n != GRAPH_OUTPUT) else { return };
        let targets: Vec<u64> = self.g.mappings.iter().filter(|m| m.source == node).map(|m| m.target).collect();
        for t in targets {
            self.ask(t);
        }
        if self.windows_offered && self.g.node(node).is_some_and(|n| !self.windows.contains_key(&n.id)) {
            self.windows.insert(node, false);
            self.out.push((Request::Window(node), "window.info", json!({"node": node})));
        }
    }

    fn ask(&mut self, node: u64) {
        if self.params.contains_key(&node) || self.asked.contains(&node) || self.g.node(node).is_none() {
            return;
        }
        self.asked.push(node);
        self.out.push((Request::List(node), "params.list", json!({"node": node})));
    }

    /// Whether an edit was refused: the shell then asks the graph again.
    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) -> bool {
        match (request, result) {
            (Request::Meters, Ok(r)) => self.meters(&r),
            (Request::Status, Ok(r)) => self.status(&r),
            (Request::List(node), r) => {
                self.asked.retain(|n| *n != node);
                if let Ok(r) = r {
                    let list = r["parameters"].as_array().into_iter().flatten().map(|p| Param { id: p["id"].as_u64().unwrap_or(0), name: p["name"].as_str().unwrap_or_default().into(), flags: p["flags"].as_u64().unwrap_or(0) }).collect();
                    self.params.insert(node, list);
                } // refused: not cached, asked again the next time the menu needs it
                if let Some(lane) = self.waiting_lane.filter(|_| self.asked.is_empty()) {
                    self.waiting_lane = None;
                    self.said.clear();
                    self.ready_menu = self.lane_menu(lane);
                }
                self.show();
            }
            (Request::Window(node), Ok(r)) => {
                self.windows.insert(node, r["available"].as_bool().unwrap_or(false));
                self.show();
            }
            (Request::Add, Ok(r)) if r["node"].as_u64().is_some() => self.out.push((Request::Edit, "graph.commit", json!({}))),
            (Request::SpliceAdd, Ok(r)) => {
                if let (Some(new_node), Some(splice)) = (r["node"].as_u64(), self.pending_splice.take()) {
                    self.said.clear();
                    if self.g.wires.iter().any(|w| w.id == splice.wire_id) {
                        self.out.push((Request::SpliceWire(new_node), "wires.splice", json!({"wire": splice.wire_id, "node": new_node})));
                    } else {
                        // Wire disappeared while picker was open: roll back the newly added plugin.
                        self.out.push((Request::Edit, "graph.remove", json!({"node": new_node, "userWires": "reconnect"})));
                        self.out.push((Request::Edit, "graph.commit", json!({})));
                        self.said = "Wire was removed before plugin could be inserted".into();
                    }
                    self.show();
                }
            }
            (Request::SpliceWire(new_node), Ok(_)) => {
                self.selected_wire = None;
                self.routed = Some((new_node, 0));
                self.out.push((Request::Edit, "graph.commit", json!({})));
                self.show();
            }
            (Request::SpliceWire(new_node), Err(e)) if e.code != 0 => {
                // Splice refused (e.g. incompatible ports or cycle): remove the newly added plugin so the graph stays untouched.
                self.out.push((Request::Edit, "graph.remove", json!({"node": new_node, "userWires": "reconnect"})));
                self.out.push((Request::Edit, "graph.commit", json!({})));
                self.said = crate::client::refusal(&e);
                self.show();
                return true;
            }
            (Request::LaneAdd(op), Ok(r)) => {
                if let Some(control) = r["control"].as_u64() {
                    self.lane_made(op, control);
                }
            }
            (Request::Edit | Request::Add | Request::SpliceAdd | Request::LaneAdd(_), Err(e)) if e.code != 0 => {
                self.pending_splice = None;
                self.said = crate::client::refusal(&e);
                self.show();
                return true;
            }
            _ => {}
        }
        false
    }

    /// An edit, committed as the JUCE setters commit.
    fn edit(&mut self, method: &'static str, params: Value) {
        self.said.clear();
        self.out.push((Request::Edit, method, params));
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    /// A menu ready for the shell to open.
    pub fn take_menu(&mut self) -> Option<(String, Vec<Item>)> {
        self.ready_menu.take()
    }

    // The drawing.

    fn routing_options(&self) -> wires::RoutingOptions<'_> {
        wires::RoutingOptions {
            shown_outputs: Some(&self.shown_outputs),
            midi_inputs: &self.midi_inputs,
            shown_midi: &self.shown_midi,
        }
    }

    fn routing_nodes(&self) -> wires::Routing {
        wires::read_routing_with(&self.g, &self.routing_options())
    }

    fn note_source_port(&self, w: &wires::Wire) -> u64 {
        wires::note_source_port(&self.routing_nodes(), &self.g, w)
    }

    fn colors(&self) -> [Color; 10] {
        let Some(ui) = self.ui.upgrade() else { return [Color::default(); 10] };
        let t = ui.global::<Theme>();
        [t.get_wire_audio(), t.get_wire_notes(), t.get_wire_disabled(), t.get_wire_draining(), t.get_wire_unconnected(), t.get_wire_control(), t.get_positive(), t.get_warning(), t.get_danger(), t.get_accent()]
    }

    fn part_of_node(&self, node: u64) -> u64 {
        self.g.owner(node).map_or(0, |p| p.id)
    }

    /// Whether wire `w` touches what is chosen.
    fn touches(&self, w: &wires::Wire) -> bool {
        if let Some(wid) = self.selected_wire {
            return w.id == wid;
        }
        if self.routed_part != 0 {
            return self.part_of_node(w.from) == self.routed_part || self.part_of_node(w.to) == self.routed_part;
        }
        match self.routed {
            Some((GRAPH_INPUT, port)) => w.from == GRAPH_INPUT && if w.notes { port == self.note_source_port(w) } else { w.from_port == port },
            Some((GRAPH_OUTPUT, port)) => w.to == GRAPH_OUTPUT && w.to_port == port,
            Some((node, _)) => w.from == node || w.to == node,
            None => true,
        }
    }

    fn focus(&self) -> bool {
        self.routed.is_some() || self.routed_part != 0 || self.selected_wire.is_some()
    }

    fn canvas(&self) -> (f64, f64) {
        self.ui.upgrade().map_or((0., 0.), |ui| {
            let s = ui.global::<RoutingState>();
            (f64::from(s.get_canvas_width()), f64::from(s.get_canvas_height()))
        })
    }

    /// Effective layout dimensions: when Mod is off, ignore the bottom row reserved for control pills.
    fn layout_size(&self) -> (f64, f64) {
        if self.mod_on || self.layout.controls.is_empty() {
            (f64::from(self.layout.width.max(1)), f64::from(self.layout.height.max(1)))
        } else {
            let (mut w, mut h) = (1, 1);
            for b in &self.layout.boxes {
                w = w.max(b.bounds.x + b.bounds.w);
                h = h.max(b.bounds.y + b.bounds.h);
            }
            (f64::from(w), f64::from(h))
        }
    }

    /// The cursor's places on the canvas: the frames, parts, plugins and ends, then (when Mod is on) the
    /// controls, in columns from the left, top to bottom.
    fn make_order(&self) -> Vec<Pick> {
        let mut places: Vec<((i32, i32, i32), Pick)> = vec![];
        for (i, b) in self.layout.boxes.iter().enumerate() {
            places.push(((b.bounds.x, b.bounds.y, i32::from(b.kind != BoxKind::Frame)), if b.kind == BoxKind::Frame { Pick::Frame(i) } else { Pick::Box(i) }));
        }
        if self.mod_on {
            for (i, c) in self.layout.controls.iter().enumerate() {
                places.push(((c.bounds.x, c.bounds.y, 2), Pick::Control(i)));
            }
        }
        places.sort_by_key(|p| p.0);
        places.into_iter().map(|p| p.1).collect()
    }

    fn px(&self, p: Pt) -> (f64, f64) {
        (self.origin.0 + p.x * self.scale, self.origin.1 + p.y * self.scale)
    }

    fn rect(&self, r: wires::Rect) -> (f32, f32, f32, f32) {
        let (x, y) = self.px(Pt { x: f64::from(r.x), y: f64::from(r.y) });
        (x as f32, y as f32, (f64::from(r.w) * self.scale) as f32, (f64::from(r.h) * self.scale) as f32)
    }

    /// The window's view: the layout fitted to the canvas, the boxes, wires and lines, the panel and the
    /// buttons, each row set only when it changed.
    pub fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (cw, ch) = self.canvas();
        if self.dirty {
            self.layout = wires::layout_routing_with(&self.g, self.collapsed, &self.expanded, &Metrics::default(), &self.routing_options());
            self.dirty = false;
        }
        // The drawing is not shrunk to fit: its type is the theme's small size at the least (the reference scales it
        // down with no floor, to a few pixels). What does not fit the canvas is scrolled: a drag, or the cursor
        // reaching a place that is out of view.
        let (lw, lh) = self.layout_size();
        // The theme's type scale, at the least 1, and the user's zoom over it (Fit brings it back to 1).
        self.scale = f64::from(ui.global::<Theme>().get_font_scale()).max(1.) * self.zoom;
        self.origin = (((cw - lw * self.scale) / 2.).max(0.), ((ch - lh * self.scale) / 2.).max(0.));
        let (content_w, content_h) = (cw.max(lw * self.scale), ch.max(lh * self.scale));
        self.order = self.make_order();
        if matches!(self.stop, Some(Stop::Canvas(i)) if i >= self.order.len()) {
            self.stop = None;
            self.editing = false;
        }
        let view = ui.global::<RoutingState>();
        let mut pan = (f64::from(view.get_pan_x()).clamp(0., content_w - cw), f64::from(view.get_pan_y()).clamp(0., content_h - ch));
        match self.stop {
            Some(Stop::Canvas(i)) if self.followed != Some(i) => {
                self.followed = Some(i);
                if let Some(at) = self.order.get(i).copied() {
                    let bounds = match at {
                        Pick::Frame(b) | Pick::Box(b) => self.layout.boxes[b].bounds,
                        Pick::Control(c) => self.layout.controls[c].bounds,
                    };
                    let (x, y, w, h) = self.rect(bounds);
                    let room = 8. * self.scale;
                    pan = (follow(pan.0, f64::from(x), f64::from(w), cw, room), follow(pan.1, f64::from(y), f64::from(h), ch, room));
                }
            }
            Some(Stop::Canvas(_)) => {}
            _ => self.followed = None,
        }
        let pan = (pan.0.clamp(0., content_w - cw), pan.1.clamp(0., content_h - ch));
        view.set_content_width(content_w as f32);
        view.set_content_height(content_h as f32);
        if (f64::from(view.get_pan_x()) - pan.0).abs() > 0.01 {
            view.set_pan_x(pan.0 as f32);
        }
        if (f64::from(view.get_pan_y()) - pan.1).abs() > 0.01 {
            view.set_pan_y(pan.1 as f32);
        }
        let colors = self.colors();
        let routing = self.routing_nodes();
        // What stays bright: what is chosen and what its wires reach.
        let focus = self.focus();
        let mut reached: HashSet<u64> = HashSet::new();
        let mut reached_ends: HashSet<(u64, u64)> = HashSet::new();
        let mut reached_parts: HashSet<u64> = HashSet::new();
        if let Some((n, port)) = self.routed {
            if n == GRAPH_INPUT || n == GRAPH_OUTPUT {
                reached_ends.insert((n, port));
            }
        }
        for p in &self.layout.paths {
            let w = &self.g.wires[p.wire];
            if self.touches(w) {
                if w.from == GRAPH_INPUT {
                    let fp = if w.notes { wires::note_source_port(&routing, &self.g, w) } else { w.from_port };
                    reached_ends.insert((GRAPH_INPUT, fp));
                }
                if w.to == GRAPH_OUTPUT {
                    reached_ends.insert((GRAPH_OUTPUT, w.to_port));
                }
                for n in [w.from, w.to] {
                    reached.insert(n);
                    let part = self.part_of_node(n);
                    if part != 0 {
                        reached_parts.insert(part);
                    }
                }
            }
        }
        let cursor = match self.stop {
            Some(Stop::Canvas(i)) => self.order.get(i).copied(),
            _ => None,
        };
        let failed = |node: u64| self.failures.iter().any(|f| f.0 == node && node != 0);
        let (mut frames, mut boxes, mut controls) = (vec![], vec![], vec![]);
        let mut box_bright = vec![true; self.layout.boxes.len()];
        self.frame_ids.clear();
        self.box_ids.clear();
        for (i, b) in self.layout.boxes.iter().enumerate() {
            let (x, y, w, h) = self.rect(b.bounds);
            let bright = !focus
                || if b.kind == BoxKind::Node {
                    if b.node == GRAPH_INPUT || b.node == GRAPH_OUTPUT {
                        reached_ends.contains(&(b.node, b.port))
                    } else {
                        reached.contains(&b.node) || (self.routed_part != 0 && b.part == self.routed_part)
                    }
                } else {
                    b.part == self.routed_part || reached_parts.contains(&b.part)
                };
            box_bright[i] = bright;
            let mut p = PBox { x, y, w, h, name: b.name.clone(), detail: b.detail.clone(), chips: b.chips.clone(), bright, unavailable: b.unavailable, ..Default::default() };
            match b.kind {
                BoxKind::Frame => {
                    p.chosen = b.part == self.routed_part;
                    p.chevron = if self.collapsed { 2 } else { 0 };
                    p.cursor = cursor == Some(Pick::Frame(i));
                    self.frame_ids.push(i);
                    frames.push(p);
                }
                BoxKind::Part => {
                    p.part = true;
                    p.chosen = b.part == self.routed_part;
                    p.chevron = 1;
                    p.tint = match self.g.parts.iter().find(|x| x.id == b.part) {
                        Some(x) if x.draining => 1,
                        Some(x) if x.mute => 2,
                        _ => 0,
                    };
                    p.cursor = cursor == Some(Pick::Box(i));
                    self.box_ids.push(i);
                    boxes.push(p);
                }
                BoxKind::Node => {
                    p.chosen = self.routed.is_some_and(|(n, port)| n == b.node && ((b.node != GRAPH_INPUT && b.node != GRAPH_OUTPUT) || port == b.port));
                    p.off = self.g.disabled(b.node);
                    p.failed = failed(b.node);
                    p.badge = routing.find(b.node, b.port).is_some_and(|n| n.user_wires && n.part != 0);
                    p.cursor = cursor == Some(Pick::Box(i));
                    self.box_ids.push(i);
                    boxes.push(p);
                }
            }
        }
        if self.mod_on {
            for (i, c) in self.layout.controls.iter().enumerate() {
                let (x, y, w, h) = self.rect(c.bounds);
                controls.push(PBox { x, y, w, h, name: c.name.clone(), bright: true, cursor: cursor == Some(Pick::Control(i)), ..Default::default() });
            }
        }
        // Visible color-coded ports on every box.
        let active_port = self.drag.as_ref().map(|d| d.from_port).or(self.wiring_from);
        let hovered_port = self.drag.as_ref().and_then(|d| d.hovered);
        let port_cursor = match self.stop {
            Some(Stop::Port(i)) => Some(i),
            _ => None,
        };
        let mut ports_now = Vec::with_capacity(self.layout.ports.len());
        for (i, pt) in self.layout.ports.iter().enumerate() {
            let (px, py) = self.px(pt.pos);
            let active = active_port == Some(i);
            let target = active_port.is_some_and(|from| from != i && self.layout.ports.get(from).is_some_and(|a| self.can_connect(a, pt)));
            let kind = match pt.kind {
                PortKind::Notes => 0,
                PortKind::AudioMono => 1,
                PortKind::AudioStereo => 2,
            };
            let same_side_kind = self.layout.ports.iter().filter(|other| other.box_index == pt.box_index && other.is_input == pt.is_input && other.kind.is_notes() == pt.kind.is_notes()).count();
            let label = if same_side_kind >= 2 { short_port_label(&pt.name) } else { String::new() };
            ports_now.push(PPort {
                x: px as f32,
                y: py as f32,
                is_input: pt.is_input,
                kind,
                active,
                target,
                hovered: hovered_port == Some(i),
                cursor: port_cursor == Some(i),
                bright: box_bright.get(pt.box_index).copied().unwrap_or(true),
                label,
            });
        }
        // Live dashed accent rubber-band wire while dragging from a port.
        let drag_commands = if let Some(d) = self.drag.as_ref().filter(|d| d.moved) {
            if let Some(from) = self.layout.ports.get(d.from_port) {
                let start = self.px(from.pos);
                let end = d.hovered.and_then(|h| self.layout.ports.get(h)).map_or(d.pos, |p| self.px(p.pos));
                let pts = if from.is_input { [end, start] } else { [start, end] };
                wire_commands(&pts, 1, 0., Some((6., 4.)))
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        // Wires, in the theme's colors: a line per channel of a bus, dashed when disabled or draining;
        // selected wire highlights in accent.
        let [audio, notes, disabled, draining, unconnected, _control, positive, warning, danger, accent] = colors;
        let mut wires_now = vec![];
        self.wire_hit_paths.clear();
        for p in &self.layout.paths {
            if p.points.len() < 2 {
                continue;
            }
            let w = &self.g.wires[p.wire];
            let screen: Vec<(f64, f64)> = p.points.iter().map(|q| self.px(*q)).collect();
            let sampled = sample_wire(&screen);
            let mid = polyline_midpoint(&sampled);
            self.wire_hit_paths.push((w.id, sampled));
            let selected = self.selected_wire == Some(w.id);
            let peak = self.peaks.get(&w.id).copied();
            let sounding = self.meters_on && !w.notes && w.connected && p.state == WireState::Enabled && peak.is_some_and(|v| v >= 0.001); // -60 dB
            let color = if selected {
                accent
            } else if !w.connected {
                unconnected
            } else if p.state == WireState::Draining {
                draining
            } else if p.state == WireState::Disabled {
                disabled
            } else if sounding {
                match peak.unwrap_or(0.) {
                    v if v >= 0.708 => danger,
                    v if v >= 0.251 => warning,
                    _ => positive,
                }
            } else if w.notes {
                notes
            } else {
                audio
            };
            let user = w.part.is_none();
            let alpha = if selected { 1. } else if focus && !self.touches(w) { 0.15 } else if user || sounding { 1. } else { 0.75 };
            let base_w = if selected { 3.2 } else if user || p.state == WireState::Draining { 2.5 } else { 1.75 };
            let width = base_w * self.scale.max(0.6);
            let lines = wires::wire_channels(w, &self.g).min(8) as usize;
            let line = if lines > 1 { width * 0.7 } else { width };
            let gap = width * 0.5;
            let dash = (w.connected && p.state != WireState::Enabled).then_some((6., 4.));
            let mono_badge = wires::wire_is_mono_to_stereo(w, &self.g);
            wires_now.push(PWire { commands: wire_commands(&screen, lines, line + gap, dash), color, width: line as f32, alpha, mono_badge, label: p.label.clone(), mid: (mid.0 as f32, mid.1 as f32) });
        }
        // Control lines (only shown when Mod toggle is on).
        let mut links_now = vec![];
        if self.mod_on {
            for l in &self.layout.links {
                let points: Vec<(f64, f64)> = if l.points.is_empty() { vec![self.px(l.from), self.px(l.to)] } else { l.points.iter().map(|q| self.px(*q)).collect() };
                let lit = !focus || self.routed.is_some_and(|(n, _)| l.source == n || l.target == n);
                let to = self.px(l.to);
                links_now.push(PLink { commands: rounded(&points, 8. * self.scale), width: (2. * self.scale.max(0.6)) as f32, alpha: if lit { 1. } else { 0.15 }, dot: (to.0 as f32, to.1 as f32) });
            }
        }
        sync(&self.frames, &mut self.last_frames, frames, PBox::slint);
        sync(&self.boxes, &mut self.last_boxes, boxes, PBox::slint);
        sync(&self.ports, &mut self.last_ports, ports_now, PPort::slint);
        sync(&self.controls, &mut self.last_controls, controls, PBox::slint);
        sync(&self.wires, &mut self.last_wires, wires_now, |w| RoutingWire {
            commands: w.commands.as_str().into(),
            color: w.color,
            width: w.width,
            alpha: w.alpha,
            mono_badge: w.mono_badge,
            label: w.label.as_str().into(),
            mid_x: w.mid.0,
            mid_y: w.mid.1,
        });
        sync(&self.links, &mut self.last_links, links_now, |l| RoutingLink { commands: l.commands.as_str().into(), width: l.width, alpha: l.alpha, dot_x: l.dot.0, dot_y: l.dot.1 });
        view.set_dragging_wire(self.drag.is_some());
        view.set_drag_wire_commands(drag_commands.as_str().into());
        // The panel.
        let units = ui.global::<RoutingState>().get_panel_units().max(1) as f32;
        let per = ui.global::<RoutingState>().get_panel_rows().max(1) as usize;
        let rows = self.packed(units);
        if matches!(self.stop, Some(Stop::Panel(r, _)) if r >= rows.len()) {
            self.stop = None;
            self.editing = false;
        }
        if let Some(Stop::Panel(r, _)) = self.stop {
            self.panel_first = r / per * per;
        }
        self.panel_first = if self.panel_first >= rows.len() { 0 } else { self.panel_first / per * per };
        let end = rows.len().min(self.panel_first + per);
        let at = match self.stop {
            Some(Stop::Panel(r, c)) => Some((r, c)),
            _ => None,
        };
        let editing = self.editing;
        let first = self.panel_first;
        // The rows of the view, and with them where the cursor is, so a row is set only when it changed.
        let compare: Vec<(PRow, Option<usize>)> = rows[first..end].iter().enumerate().map(|(i, r)| (r.clone(), at.filter(|a| a.0 == first + i).map(|a| a.1))).collect();
        if self.last_panel != compare || self.last_editing != editing {
            let now: Vec<PanelRowData> = compare
                .iter()
                .map(|(r, cursor)| PanelRowData {
                    kind: r.kind,
                    text: r.text.as_str().into(),
                    cells: ModelRc::new(VecModel::from(
                        r.cells.iter().enumerate().map(|(c, x)| PanelCellData { kind: x.kind, label: x.label.as_str().into(), on: x.on, value: x.value, width: x.width, enabled: x.enabled, cursor: *cursor == Some(c), editing: editing && *cursor == Some(c) }).collect::<Vec<_>>(),
                    )),
                })
                .collect();
            update(&self.panel, now);
            self.last_panel = compare;
            self.last_editing = editing;
        }
        let state = ui.global::<RoutingState>();
        state.set_scale(self.scale as f32);
        state.set_zoom_cursor(match self.stop {
            Some(Stop::Zoom(i)) => i as i32 + 1,
            _ => 0,
        });
        state.set_panel_need(rows.len() as i32);
        state.set_more_panel(rows.len() > per);
        state.set_message(self.said.as_str().into());
        let failure = self.failures.first().map(|f| format!("{} is silent: {}", f.1, f.2)).unwrap_or_default();
        if self.said.is_empty() && !failure.is_empty() {
            state.set_message(failure.into());
        }
        state.set_view(if rows.len() > per { format!("Panel {}–{} of {}", self.panel_first + 1, end, rows.len()) } else { String::new() }.into());
    }

    /// The screen's own actions, which the top bar carries: add plugin/I/O, collapse parts, meters, mod lines.
    pub fn bar_tools(&self) -> Vec<crate::topbar::Tool> {
        vec![
            crate::topbar::Tool::new("+ Add"),
            crate::topbar::Tool { on: self.collapsed, ..crate::topbar::Tool::new("Collapse") },
            crate::topbar::Tool { on: self.meters_on, ..crate::topbar::Tool::new("Meters") },
            crate::topbar::Tool { on: self.mod_on, ..crate::topbar::Tool::new("Mod") },
        ]
    }

    /// `+ Add` menu: Plugin…, MIDI Input…, and (when hidden extra outputs exist) Audio Output… (#1031, #1032).
    fn add_menu(&mut self) -> (String, Vec<Item>) {
        self.choices.clear();
        let mut items = vec![];
        self.choices.push(Choice::AddPlugin);
        items.push(Item::choice("Plugin…", self.choices.len() - 1));
        // MIDI Input… submenu: Built-in keys, DIN MIDI, and connected USB/network/app MIDI devices.
        let rule = |kind: &str, port: i64, pattern: &str, matches: &str| json!({"kind": kind, "port": port, "pattern": pattern, "match": matches});
        let mut midi_entries: Vec<(String, Vec<Value>)> = vec![
            ("Built-in keys".into(), vec![rule("builtIn", 0, "", "contains")]),
        ];
        let mut has_port = false;
        for e in &self.midi_inputs {
            let name = e["name"].as_str().unwrap_or_default();
            let (label, r) = match e["kind"].as_str() {
                Some("builtIn") => continue,
                Some("port") => {
                    has_port = true;
                    let p = e["port"].as_i64().unwrap_or(0);
                    let r = rule("port", p, "", "contains");
                    let lbl = if name.is_empty() {
                        if p == 0 { "DIN MIDI".into() } else { format!("DIN MIDI {}", p + 1) }
                    } else {
                        format!("DIN MIDI ({name})")
                    };
                    (lbl, r)
                }
                Some("network") => (if name.is_empty() { "Network MIDI".into() } else { name.to_string() }, rule("network", 0, name, "equals")),
                Some("app") => (if name.is_empty() { "App MIDI".into() } else { name.to_string() }, rule("app", 0, name, "equals")),
                _ => {
                    if name.is_empty() {
                        continue;
                    }
                    (name.to_string(), rule("usbNamed", 0, name, "equals"))
                }
            };
            let rules = vec![r];
            if !midi_entries.iter().any(|(_, existing)| wires::same_midi_rules(existing, &rules)) {
                midi_entries.push((label, rules));
            }
        }
        if !has_port {
            let din = vec![rule("port", 0, "", "contains")];
            if !midi_entries.iter().any(|(_, existing)| wires::same_midi_rules(existing, &din)) {
                midi_entries.insert(1, ("DIN MIDI".into(), din));
            }
        }
        let mut midi_items = Vec::with_capacity(midi_entries.len());
        for (label, rules) in midi_entries {
            self.choices.push(Choice::AddMidiInput(rules));
            midi_items.push(Item::choice(label, self.choices.len() - 1));
        }
        items.push(Item::sub("MIDI Input…", midi_items));
        // Audio Output… submenu: only when extra output ports (id > 0) exist that aren't currently shown on canvas.
        let routing = self.routing_nodes();
        let mut out_items = vec![];
        for p in &self.g.outputs {
            if p.id == 0 || routing.find(GRAPH_OUTPUT, p.id).is_some() {
                continue;
            }
            let base = if p.name.is_empty() { format!("Output {}", p.id + 1) } else { p.name.clone() };
            let label = if p.mirror_main { format!("{base} (Mirror Main)") } else { base };
            self.choices.push(Choice::AddAudioOutput(p.id, p.mirror_main));
            out_items.push(Item::choice(label, self.choices.len() - 1));
        }
        if !out_items.is_empty() {
            items.push(Item::sub("Audio Output…", out_items));
        }
        ("Add".into(), items)
    }

    // The panel.

    fn cell(act: Act, label: &str, width: f32) -> PCell {
        PCell { act, kind: 0, label: label.into(), on: false, value: 0., width, enabled: true }
    }

    fn endpoint_name(&self, node: u64, port: u64, notes: bool) -> String {
        if node == GRAPH_INPUT {
            if notes {
                if wires::is_notes_port(port) {
                    if let Some(n) = self.routing_nodes().find(GRAPH_INPUT, port) {
                        return n.name.clone();
                    }
                }
                "Keys & MIDI".into()
            } else {
                self.g.inputs.iter().find(|p| p.id == port).filter(|p| !p.name.is_empty()).map_or_else(|| "Audio in".into(), |p| p.name.clone())
            }
        } else if node == GRAPH_OUTPUT {
            self.g
                .outputs
                .iter()
                .find(|p| p.id == port)
                .filter(|p| !p.name.is_empty())
                .map(|p| p.name.clone())
                .or_else(|| self.routing_nodes().find(GRAPH_OUTPUT, port).map(|n| n.name.clone()))
                .unwrap_or_else(|| if port == 1 { "Sub".into() } else { "Output".into() })
        } else {
            self.g.name_of(node)
        }
    }

    fn audio_channel_label(&self, w: &wires::Wire) -> String {
        if !w.channels.is_empty() {
            let src: BTreeSet<u64> = w.channels.iter().map(|c| c.0).collect();
            if src.len() == 1 {
                return match src.into_iter().next().unwrap_or(0) {
                    0 => "Mono L".into(),
                    1 => "Mono R".into(),
                    n => format!("Mono {}", n + 1),
                };
            }
            return format!("Ch 1–{}", src.len());
        }
        if wires::wire_channels(w, &self.g) == 1 { "Mono".into() } else { "Stereo".into() }
    }

    /// Slim single-row context bar for a selected wire or selected box (#1012).
    fn panel_rows(&self) -> Vec<PRow> {
        let mut rows = vec![];
        // Selected wire: slim single-row context bar with Source -> Dest, Level, Channels, On, M, S, + Insert Plugin, Disconnect.
        if let Some(wid) = self.selected_wire {
            if let Some(w) = self.g.wires.iter().find(|w| w.id == wid) {
                let src_port = if w.notes && w.from == GRAPH_INPUT { self.note_source_port(w) } else { w.from_port };
                let src = self.endpoint_name(w.from, src_port, w.notes);
                let dst = self.endpoint_name(w.to, w.to_port, w.notes);
                let user = w.part.is_none();
                let mut cells = vec![];
                if w.notes {
                    if w.from == GRAPH_INPUT && user {
                        let channel = zone_channel(&w.zones);
                        let label = match channel {
                            -1 => "Several channels".to_string(),
                            0 => "Wire channel: any".to_string(),
                            n => format!("Wire channel: {n}"),
                        };
                        cells.push(PCell { kind: 3, ..Self::cell(Act::WireChannel(w.id), &label, 1.1) });
                    }
                    cells.push(PCell { kind: 1, on: w.enabled, ..Self::cell(Act::WireOn(w.id), "On", 0.45) });
                    if user {
                        cells.push(Self::cell(Act::InsertPluginOnWire(w.id), "+ Insert Plugin", 1.05));
                        cells.push(Self::cell(Act::Disconnect(w.id), "Disconnect", 0.8));
                    }
                } else {
                    cells.push(PCell { kind: 2, value: w.level.clamp(0., 1.) as f32, enabled: w.split == 0, ..Self::cell(Act::WireLevel(w.id), "", 1.2) });
                    let ch_label = self.audio_channel_label(w);
                    cells.push(PCell { enabled: user && self.wire_audio_channels_capable(w), ..Self::cell(Act::WireAudioChannels(w.id), &ch_label, 0.7) });
                    cells.push(PCell { kind: 1, on: w.enabled, ..Self::cell(Act::WireOn(w.id), "On", 0.45) });
                    cells.push(PCell { kind: 1, on: w.mute, ..Self::cell(Act::WireMute(w.id), "M", 0.3) });
                    cells.push(PCell { kind: 1, on: w.solo, ..Self::cell(Act::WireSolo(w.id), "S", 0.3) });
                    if user {
                        cells.push(Self::cell(Act::InsertPluginOnWire(w.id), "+ Insert Plugin", 1.05));
                        cells.push(Self::cell(Act::Disconnect(w.id), "Disconnect", 0.8));
                    }
                }
                rows.push(PRow { kind: 3, text: format!("{src} → {dst}"), cells });
            }
            return rows;
        }
        if self.routed_part != 0 {
            let part = self.g.parts.iter().find(|p| p.id == self.routed_part);
            let mut cells = vec![Self::cell(Act::OpenPart(self.routed_part), "Open part", 0.8)];
            if self.collapsed {
                cells.push(Self::cell(Act::ToggleExpand(self.routed_part), if self.expanded.contains(&self.routed_part) { "Collapse" } else { "Expand" }, 0.8));
            }
            if self.primary_port_for_selection().is_some() {
                cells.push(Self::cell(Act::Connect, "Connect", 0.7));
            }
            if !self.touching_wires().is_empty() {
                cells.push(Self::cell(Act::Wires, "Wires...", 0.7));
            }
            rows.push(PRow { kind: 3, text: part.map_or(String::new(), |p| p.name.clone()), cells });
            return rows;
        }
        let Some((node, port)) = self.routed else {
            return rows;
        };
        let routing = self.routing_nodes();
        let Some(chosen) = routing.find(node, port) else { return rows };
        let info = self.g.node(node);
        let sends_notes = if node == GRAPH_INPUT { wires::is_notes_port(port) } else { info.is_some_and(|n| n.note_outputs > 0) };
        let mut cells = vec![];
        if node == GRAPH_OUTPUT && chosen.unavailable {
            // Stage-safe unavailable output ghost block: 1-tap Route to Main (+ other available outputs, #1032).
            cells.push(Self::cell(Act::RouteOutputTo(port, 0), "Route to Main", 1.0));
            for p in &self.g.outputs {
                if p.id > 0 {
                    let target_name = if p.name.is_empty() { format!("Output {}", p.id + 1) } else { p.name.clone() };
                    cells.push(Self::cell(Act::RouteOutputTo(port, p.id), &format!("Route to {target_name}"), 1.0));
                }
            }
            if !self.touching_wires().is_empty() {
                cells.push(Self::cell(Act::Wires, "Wires...", 0.7));
            }
        } else {
            if self.primary_port_for_selection().is_some() {
                cells.push(Self::cell(Act::Connect, "Connect", 0.7));
            }
            if !self.touching_wires().is_empty() {
                cells.push(Self::cell(Act::Wires, "Wires...", 0.7));
            }
            if node == GRAPH_OUTPUT && port > 0 {
                let mirrored = self.g.outputs.iter().find(|p| p.id == port).is_some_and(|p| p.mirror_main);
                let label = if mirrored { "Independent" } else { "Mirror Main" };
                cells.push(Self::cell(Act::ToggleOutputMirror(port, !mirrored), label, 0.9));
            }
        }
        if sends_notes && node == GRAPH_INPUT && port == NOTES_PORT && self.keys_offered {
            cells.push(Self::cell(Act::Keys, "Keyboard", 0.8));
        }
        let lanes: &[(u64, String)] = info.map_or(&[], |n| &n.lanes);
        if !lanes.is_empty() {
            cells.push(Self::cell(Act::ConnectLane, "Connect lane to...", 1.0));
        }
        if node != GRAPH_INPUT && node != GRAPH_OUTPUT {
            let off = self.g.disabled(node);
            cells.push(Self::cell(Act::Power(node, off), if off { "Turn on" } else { "Turn off" }, 0.7));
            if chosen.part != 0 {
                // Its editor first, where the cursor lands (#531).
                cells.insert(0, Self::cell(Act::EditNode(chosen.part, node), "Edit", 0.7));
                cells.push(Self::cell(Act::OpenPart(chosen.part), "Part settings", 1.0));
            }
            cells.push(Self::cell(Act::Remove(chosen.part, node), "Remove", 0.7));
            if self.windows_offered && self.windows.get(&node) == Some(&true) {
                cells.push(Self::cell(Act::Window(node), "Open plugin window", 1.4));
            }
        }
        rows.push(PRow { kind: 3, text: format!("{}{}", chosen.name, if chosen.part != 0 { format!("  ·  {}", chosen.part_name) } else { String::new() }), cells });
        // Its lanes' control lines: a mapping to a parameter, or a control it drives, each with Disconnect.
        for (lane, name) in lanes {
            let mut reached: Vec<String> = vec![];
            for m in self.g.mappings.iter().filter(|m| m.source == node && m.lane == *lane) {
                let param = self.params.get(&m.target).and_then(|l| l.iter().find(|p| p.id == m.param)).map_or(m.param.to_string(), |p| p.name.clone());
                reached.push(format!("{} · {}", self.g.node(m.target).map_or(String::new(), |n| n.name.clone()), param));
            }
            for m in self.g.macros.iter().filter(|m| m.source == Some((node, *lane))) {
                reached.push(format!("control {} ({} {})", m.name, m.targets, if m.targets == 1 { "target" } else { "targets" }));
            }
            if reached.is_empty() {
                continue;
            }
            rows.push(PRow { kind: 2, text: format!("{name} → {}", reached.join(", ")), cells: vec![Self::cell(Act::DisconnectLane(node, *lane), "Disconnect", 0.8)] });
        }
        rows
    }

    /// The panel's rows with a row's cells wrapped onto more rows where `units` button widths do not hold them.
    fn packed(&self, units: f32) -> Vec<PRow> {
        let mut out = vec![];
        for r in self.panel_rows() {
            if r.cells.is_empty() {
                out.push(r);
                continue;
            }
            let mut line = PRow { cells: vec![], ..r.clone() };
            let mut used = 0.;
            for c in r.cells {
                if !line.cells.is_empty() && used + c.width > units {
                    out.push(line);
                    line = PRow { kind: 3, text: String::new(), cells: vec![] };
                    used = 0.;
                }
                used += c.width;
                line.cells.push(c);
            }
            out.push(line);
        }
        out
    }

    fn panel_units(&self) -> f32 {
        self.ui.upgrade().map_or(1., |ui| ui.global::<RoutingState>().get_panel_units().max(1) as f32)
    }

    /// Where the cursor can go in the panel: each cell that does something.
    fn panel_stops(&self) -> Vec<(usize, usize)> {
        let rows = self.packed(self.panel_units());
        let mut v = vec![];
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate() {
                if cell.enabled && cell.act != Act::None {
                    v.push((r, c));
                }
            }
        }
        v
    }

    // The menus.

    /// Unique name for a new plugin outside the parts.
    fn unique_name(&self, base: &str) -> String {
        let names: Vec<&str> = self.g.nodes.iter().map(|n| n.name.as_str()).collect();
        (1..).map(|n| if n > 1 { format!("{base} {n}") } else { base.to_string() }).find(|n| !names.contains(&n.as_str())).unwrap_or_default()
    }

    /// Adds a plugin outside the parts, named uniquely, via `graph.add` (committed when the engine replies).
    pub fn add_plugin(&mut self, p: &Plugin) {
        let name = self.unique_name(&p.name);
        self.said.clear();
        self.out.push((Request::Add, "graph.add", json!({"name": name, "path": p.path, "pluginId": p.id})));
    }

    /// Splices a chosen plugin into an existing wire (#1012): adds the plugin via `graph.add`, then on reply
    /// calls `wires.splice` atomically and commits.
    pub fn insert_plugin_on_wire(&mut self, wire_id: u64, p: &Plugin) {
        if !self.g.wires.iter().any(|w| w.id == wire_id) {
            return;
        }
        self.pending_splice = Some(PendingSplice { wire_id });
        let name = self.unique_name(&p.name);
        self.said.clear();
        self.out.push((Request::SpliceAdd, "graph.add", json!({"name": name, "path": p.path, "pluginId": p.id})));
    }

    /// Push a connect request (`graph.connect` for notes, `wires.connect` with explicit port IDs for audio).
    fn push_connect(&mut self, from: u64, from_port: u64, to: u64, to_port: u64, notes: bool) {
        if notes {
            self.out.push((Request::Edit, "graph.connect", json!({"kind": "notes", "from": from, "to": to})));
        } else {
            self.out.push((Request::Edit, "wires.connect", json!({"kind": "audio", "from": from, "to": to, "fromPort": from_port, "toPort": to_port})));
        }
    }

    /// Whether a wire already connects ports `a` and `b`.
    fn wire_exists(&self, a: &wires::LPort, b: &wires::LPort) -> bool {
        let (src, dst) = if !a.is_input { (a, b) } else { (b, a) };
        let notes = src.kind.is_notes();
        self.g.wires.iter().any(|w| {
            w.notes == notes
                && w.from == src.node
                && w.to == dst.node
                && if notes {
                    src.node != GRAPH_INPUT || self.note_source_port(w) == src.port
                } else {
                    w.from_port == src.port && w.to_port == dst.port
                }
        })
    }

    /// Whether two ports are compatible and not already connected by an existing wire.
    fn can_connect(&self, a: &wires::LPort, b: &wires::LPort) -> bool {
        wires::ports_compatible(a, b) && !self.wire_exists(a, b)
    }

    /// Connect two compatible, not-yet-connected ports by index in `layout.ports` and commit.
    /// Connecting a device-specific MIDI input block to a Part updates `parts.input.devices` in one gesture (#1031).
    fn connect_ports_by_index(&mut self, a_idx: usize, b_idx: usize) {
        let (Some(a), Some(b)) = (self.layout.ports.get(a_idx).cloned(), self.layout.ports.get(b_idx).cloned()) else { return };
        if !self.can_connect(&a, &b) {
            return;
        }
        let (src, dst) = if !a.is_input { (a, b) } else { (b, a) };
        if src.node == GRAPH_INPUT && src.kind.is_notes() && (src.port == wires::NOTES_PORT || wires::is_device_notes_port(src.port)) {
            let dst_part = if dst.part != 0 { dst.part } else { self.part_of_node(dst.node) };
            if dst_part != 0 {
                let input_obj = self.json["parts"]
                    .as_array()
                    .and_then(|parts| parts.iter().find(|p| p["id"].as_u64() == Some(dst_part)))
                    .and_then(|p| p["input"].as_object().cloned());
                let is_notes_part = input_obj.as_ref().and_then(|o| o.get("kind").and_then(Value::as_str)).is_none_or(|k| k == "notes");
                if is_notes_part {
                    let rules = if src.port == wires::NOTES_PORT {
                        self.g.parts.iter().any(|p| p.id == dst_part && !p.input_devices.is_empty()).then(Vec::new)
                    } else {
                        self.routing_nodes().find(GRAPH_INPUT, src.port).map(|n| n.midi_rules.clone())
                    };
                    if let Some(rules) = rules {
                        let mut input = input_obj.unwrap_or_default();
                        if !input.contains_key("kind") {
                            input.insert("kind".into(), json!("notes"));
                        }
                        input.insert("devices".into(), Value::Array(rules.clone()));
                        if let Some(p) = self.g.parts.iter_mut().find(|p| p.id == dst_part) {
                            p.input_devices = rules;
                        }
                        self.dirty = true;
                        self.edit("parts.input", json!({"part": dst_part, "input": Value::Object(input)}));
                        return;
                    }
                }
            }
        }
        self.said.clear();
        self.push_connect(src.node, src.port, dst.node, dst.port, src.kind.is_notes());
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    /// All connectable ports for the currently selected box or collapsed part (prefers outputs, falls back to inputs).
    fn selection_ports(&self) -> Vec<usize> {
        if self.routed_part != 0 {
            let outs: Vec<usize> = self.layout.ports.iter().enumerate()
                .filter(|(_, p)| p.part == self.routed_part && !p.is_input)
                .map(|(i, _)| i)
                .collect();
            if !outs.is_empty() {
                return outs;
            }
            return self.layout.ports.iter().enumerate()
                .filter(|(_, p)| p.part == self.routed_part && p.is_input)
                .map(|(i, _)| i)
                .collect();
        }
        let Some((node, port)) = self.routed else { return vec![] };
        let matches = |p: &wires::LPort| {
            p.part == 0 && p.node == node && ((node != GRAPH_INPUT && node != GRAPH_OUTPUT) || p.port == port)
        };
        let outs: Vec<usize> = self.layout.ports.iter().enumerate()
            .filter(|(_, p)| matches(p) && !p.is_input)
            .map(|(i, _)| i)
            .collect();
        if !outs.is_empty() {
            return outs;
        }
        self.layout.ports.iter().enumerate()
            .filter(|(_, p)| matches(p) && p.is_input)
            .map(|(i, _)| i)
            .collect()
    }

    /// Primary port index for the currently selected box or collapsed part (prefers output, falls back to input).
    fn primary_port_for_selection(&self) -> Option<usize> {
        self.selection_ports().first().copied()
    }

    /// Wires touching the currently selected box or part (empty when a wire or nothing is selected).
    fn touching_wires(&self) -> Vec<&wires::Wire> {
        if self.selected_wire.is_some() || (self.routed_part == 0 && self.routed.is_none()) {
            return vec![];
        }
        self.g.wires.iter().filter(|w| self.touches(w)).collect()
    }

    /// Enter wiring-target mode starting from `port_idx`.
    fn start_wiring_from(&mut self, port_idx: usize) {
        let targets = self.compatible_targets(port_idx);
        if targets.is_empty() {
            self.said = "No compatible ports to connect".into();
        } else {
            self.wiring_from = Some(port_idx);
            self.said = "Select a highlighted port to connect".into();
            self.stop = Some(Stop::Port(targets[0]));
        }
    }

    /// Menu of wires touching the selected box or part so hardware-only users can reach every wire action (#1012).
    fn wires_menu(&mut self) -> Option<(String, Vec<Item>)> {
        let wires: Vec<wires::Wire> = self.touching_wires().into_iter().cloned().collect();
        if wires.is_empty() {
            return None;
        }
        self.choices.clear();
        let mut items = Vec::with_capacity(wires.len());
        for w in wires {
            let src_port = if w.notes && w.from == GRAPH_INPUT { self.note_source_port(&w) } else { w.from_port };
            let src = self.endpoint_name(w.from, src_port, w.notes);
            let dst = self.endpoint_name(w.to, w.to_port, w.notes);
            let kind = if w.notes { "Notes" } else { "Audio" };
            let mut label = format!("{src} → {dst} ({kind})");
            if !w.enabled {
                label.push_str(" [Off]");
            }
            self.choices.push(Choice::SelectWire(w.id));
            items.push(Item::choice(label, self.choices.len() - 1));
        }
        Some(("Wires".into(), items))
    }

    /// Menu to choose which port to wire from when a box or part exposes multiple ports (#1012).
    fn connect_port_menu(&mut self, ports: &[usize]) -> Option<(String, Vec<Item>)> {
        if ports.is_empty() {
            return None;
        }
        self.choices.clear();
        let mut items = Vec::with_capacity(ports.len());
        for &idx in ports {
            let Some(p) = self.layout.ports.get(idx) else { continue };
            let label = if p.kind.is_notes() {
                if p.name.is_empty() { "Notes".to_string() } else { p.name.clone() }
            } else {
                let ch = match p.channels {
                    1 => "Mono".to_string(),
                    2 => "Stereo".to_string(),
                    n => format!("{n} ch"),
                };
                if p.name.is_empty() { format!("Audio ({ch})") } else { format!("{} ({ch})", p.name) }
            };
            self.choices.push(Choice::ConnectPort {
                part: p.part,
                node: p.node,
                port: p.port,
                is_input: p.is_input,
                notes: p.kind.is_notes(),
            });
            items.push(Item::choice(label, self.choices.len() - 1));
        }
        (!items.is_empty()).then_some(("Connect port".into(), items))
    }

    /// Indices of all ports compatible with `from_idx` (and not already connected), sorted left-to-right, top-to-bottom.
    fn compatible_targets(&self, from_idx: usize) -> Vec<usize> {
        let Some(from) = self.layout.ports.get(from_idx) else { return vec![] };
        let mut list: Vec<(usize, f64, f64)> = self.layout.ports.iter().enumerate()
            .filter(|(i, p)| *i != from_idx && self.can_connect(from, p))
            .map(|(i, p)| (i, p.pos.x, p.pos.y))
            .collect();
        list.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
        list.into_iter().map(|t| t.0).collect()
    }

    /// Whether both ends of an audio wire are stereo (2 channels) so Stereo / Mono L / Mono R cycling is valid.
    fn wire_audio_channels_capable(&self, w: &wires::Wire) -> bool {
        if w.notes {
            return false;
        }
        let src_ports: &[wires::Port] = if w.from == GRAPH_INPUT {
            &self.g.inputs
        } else {
            self.g.node(w.from).map_or(&[][..], |n| &n.outputs[..])
        };
        let dst_ports: &[wires::Port] = if w.to == GRAPH_OUTPUT {
            &self.g.outputs
        } else {
            self.g.node(w.to).map_or(&[][..], |n| &n.inputs[..])
        };
        let src_ch = src_ports.iter().find(|p| p.id == w.from_port).map_or(0, |p| p.channels);
        let dst_ch = dst_ports.iter().find(|p| p.id == w.to_port).map_or(0, |p| p.channels);
        src_ch == 2 && dst_ch == 2
    }

    /// Cycle audio wire channel routing between Stereo (auto), Mono L, and Mono R in place via `wires.channels`.
    fn cycle_audio_channels(&mut self, wire_id: u64) {
        let Some(w) = self.g.wires.iter().find(|w| w.id == wire_id && !w.notes && w.part.is_none()).cloned() else { return };
        if !self.wire_audio_channels_capable(&w) {
            return;
        }
        let next: Vec<(u64, u64)> = if w.channels.is_empty() || w.channels == [(0, 0), (1, 1)] {
            vec![(0, 0), (0, 1)]
        } else if w.channels.iter().all(|c| c.0 == 0) {
            vec![(1, 0), (1, 1)]
        } else {
            vec![]
        };
        let next_json: Vec<Vec<u64>> = next.iter().map(|&(a, b)| vec![a, b]).collect();
        if let Some(w) = self.g.wires.iter_mut().find(|w| w.id == wire_id) {
            w.channels = next;
        }
        self.dirty = true;
        self.edit("wires.channels", json!({"wire": wire_id, "channels": next_json}));
    }

    /// A lane of the chosen plugin to a control (one already there, or a new one) or to another plugin's
    /// parameter, which becomes a relative target of the lane's control: CLAP modulation (`laneMenu`).
    /// The parameters of every plugin it lists are read first.
    fn lane_menu_start(&mut self) -> Option<(String, Vec<Item>)> {
        let (from, _) = self.routed?;
        let missing: Vec<u64> = self.g.nodes.iter().map(|n| n.id).filter(|n| *n != from && !self.params.contains_key(n)).collect();
        if missing.is_empty() {
            return self.lane_menu(0);
        }
        self.waiting_lane = Some(0);
        self.said = "Reading the plugins' parameters...".into();
        for n in missing {
            self.ask(n);
        }
        None
    }

    fn lane_menu(&mut self, _wait: u64) -> Option<(String, Vec<Item>)> {
        let (from, _) = self.routed?;
        let info = self.g.node(from)?.clone();
        let routing = self.routing_nodes();
        self.choices.clear();
        let mut items = vec![];
        for (lane, lane_name) in &info.lanes {
            let several = info.lanes.len() > 1;
            let mut own = vec![];
            let mut controls = vec![];
            for m in self.g.macros.iter().filter(|m| m.source != Some((from, *lane))) {
                self.choices.push(Choice::LaneControl(from, *lane, m.id));
                controls.push(Item::choice(m.name.clone(), self.choices.len() - 1));
            }
            self.choices.push(Choice::LaneControl(from, *lane, 0));
            controls.push(Item::choice("New control", self.choices.len() - 1));
            own.push(Item::sub("Control", controls));
            for n in &routing.nodes {
                if n.node == from || n.node == GRAPH_INPUT || n.node == GRAPH_OUTPUT {
                    continue;
                }
                let mut params = vec![];
                for p in self.params.get(&n.node).into_iter().flatten().filter(|p| p.flags & READONLY == 0 && p.flags & HIDDEN == 0) {
                    self.choices.push(Choice::LaneParam(from, *lane, n.node, p.id));
                    params.push(Item::choice(p.name.clone(), self.choices.len() - 1));
                }
                if !params.is_empty() {
                    own.push(Item::sub(format!("{}{}", n.name, if n.part != 0 { format!(" · {}", n.part_name) } else { String::new() }), params));
                }
            }
            if several {
                items.push(Item::sub(lane_name.clone(), own));
            } else {
                items.extend(own);
            }
        }
        Some(("Connect lane to".into(), items))
    }

    /// A choice of the menu that was open.
    pub fn chosen(&mut self, id: usize) -> Outcome {
        let Some(choice) = self.choices.get(id).cloned() else { return Outcome::Stay };
        match choice {
            Choice::AddPlugin => {
                return Outcome::AddPlugin;
            }
            Choice::AddMidiInput(rules) => {
                if !self.shown_midi.iter().any(|existing| wires::same_midi_rules(existing, &rules)) {
                    self.shown_midi.push(rules.clone());
                }
                self.dirty = true;
                let routing = self.routing_nodes();
                if let Some(n) = routing.nodes.iter().find(|n| n.node == GRAPH_INPUT && wires::is_device_notes_port(n.port) && wires::same_midi_rules(&n.midi_rules, &rules)) {
                    self.routed = Some((GRAPH_INPUT, n.port));
                    self.routed_part = 0;
                    self.selected_wire = None;
                    self.panel_first = 0;
                }
            }
            Choice::AddAudioOutput(port, was_mirrored) => {
                self.shown_outputs.insert(port);
                if was_mirrored {
                    if let Some(p) = self.g.outputs.iter_mut().find(|p| p.id == port) {
                        p.mirror_main = false;
                    }
                    self.said.clear();
                    self.out.push((Request::Edit, "audio.outputMirrors", json!({"port": port, "mode": "independent"})));
                }
                self.dirty = true;
                self.routed = Some((GRAPH_OUTPUT, port));
                self.routed_part = 0;
                self.selected_wire = None;
                self.panel_first = 0;
            }
            Choice::LaneControl(node, lane, control) => {
                if control != 0 {
                    self.lane_source(node, lane, control);
                    self.out.push((Request::Edit, "graph.commit", json!({})));
                } else {
                    self.lane_add(LaneOp::Control { node, lane });
                }
            }
            Choice::LaneParam(node, lane, to, param) => {
                // The lane's control, which is made when it has none: a relative target moving around where the parameter is.
                let existing = self.g.macros.iter().find(|m| m.source == Some((node, lane))).map(|m| m.id);
                match existing {
                    Some(control) => self.lane_target(control, to, param),
                    None => self.lane_add(LaneOp::Param { node, lane, to, param }),
                }
            }
            Choice::SelectWire(wire_id) => {
                if self.g.wires.iter().any(|w| w.id == wire_id) {
                    self.routed = None;
                    self.routed_part = 0;
                    self.selected_wire = Some(wire_id);
                    self.wiring_from = None;
                    self.panel_first = 0;
                    self.stop = self.panel_stops().first().map(|&(r, c)| Stop::Panel(r, c));
                }
            }
            Choice::ConnectPort { part, node, port, is_input, notes } => {
                if let Some(port_idx) = self.layout.ports.iter().position(|p| {
                    p.part == part && p.node == node && p.port == port && p.is_input == is_input && p.kind.is_notes() == notes
                }) {
                    self.start_wiring_from(port_idx);
                }
            }
        }
        self.show();
        Outcome::Stay
    }

    fn lane_add(&mut self, op: LaneOp) {
        let node = match &op {
            LaneOp::Control { node, .. } | LaneOp::Param { node, .. } => *node,
        };
        let name = self.g.node(node).map_or("Lane".to_string(), |n| n.name.clone());
        let key = match &op {
            LaneOp::Control { node, lane } => node * 1000 + lane,
            LaneOp::Param { node, lane, .. } => node * 1000 + lane,
        };
        self.pending.insert(key, op);
        self.said.clear();
        self.out.push((Request::LaneAdd(key), "controls.add", json!({"name": name})));
    }

    fn lane_source(&mut self, node: u64, lane: u64, control: u64) {
        self.out.push((Request::Edit, "controls.source", json!({"control": control, "node": node, "lane": lane})));
    }

    /// A relative target on `to`'s `param` added to the control the lane drives, committed.
    fn lane_target(&mut self, control: u64, to: u64, param: u64) {
        let mut targets: Vec<Value> = self.json["controls"].as_array().into_iter().flatten().find(|m| m["id"].as_u64() == Some(control)).and_then(|m| m["targets"].as_array().cloned()).unwrap_or_default().iter().map(|t| Target::read(t).json()).collect();
        let mut t = Target::new(TargetKind::Parameter(to, param));
        t.relative = true;
        targets.push(t.json());
        self.out.push((Request::Edit, "controls.targets", json!({"control": control, "targets": targets})));
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    /// The control a lane's wiring waited for has a number: the rest of it.
    fn lane_made(&mut self, key: u64, control: u64) {
        let Some(op) = self.pending.remove(&key) else { return };
        match op {
            LaneOp::Control { node, lane } => {
                self.lane_source(node, lane, control);
                self.out.push((Request::Edit, "graph.commit", json!({})));
                self.out.push((Request::Edit, "controls.set", json!({"control": control, "value": 0.5})));
            }
            LaneOp::Param { node, lane, to, param } => {
                self.lane_source(node, lane, control);
                self.lane_target(control, to, param);
                self.out.push((Request::Edit, "controls.set", json!({"control": control, "value": 0.5})));
            }
        }
    }

    // Wires.

    fn mix(&mut self, wire: u64, change: impl FnOnce(&mut wires::Wire)) {
        let Some(w) = self.g.wires.iter_mut().find(|w| w.id == wire) else { return };
        change(w);
        self.dirty = true;
        let (level, pan, mute, solo) = (w.level, w.pan, w.mute, w.solo);
        self.edit("wires.mix", json!({"wire": wire, "level": level, "pan": pan, "mute": mute, "solo": solo}));
    }

    fn set_channel(&mut self, wire: u64, channel: i64) {
        self.dirty = true;
        let Some(w) = self.g.wires.iter_mut().find(|w| w.id == wire && w.notes) else { return };
        w.zones = set_zone_channel(&w.zones, channel);
        let zones = w.zones.clone();
        self.edit("wires.zones", json!({"wire": wire, "zones": zones}));
    }

    fn set_wire_on(&mut self, wire: u64, on: bool) {
        if let Some(w) = self.g.wires.iter_mut().find(|w| w.id == wire) {
            w.enabled = on;
        }
        self.dirty = true;
        self.edit("wires.enable", json!({"wire": wire, "enabled": on}));
    }

    fn disconnect_lane(&mut self, node: u64, lane: u64) {
        let mapped = self.g.mappings.iter().filter(|m| m.source == node && m.lane == lane).count();
        for _ in 0..mapped {
            self.said.clear();
            self.out.push((Request::Edit, "graph.unmap", json!({"from": node, "lane": lane})));
        }
        let macros: Vec<u64> = self.g.macros.iter().filter(|m| m.source == Some((node, lane))).map(|m| m.id).collect();
        for m in macros {
            self.out.push((Request::Edit, "controls.source", json!({"control": m})));
        }
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    // Actions.

    fn wire_of(&self, row: u64) -> Option<&wires::Wire> {
        self.g.wires.iter().find(|w| w.id == row)
    }

    /// What a press on a panel cell does.
    fn press_cell(&mut self, act: Act) -> Outcome {
        match act {
            Act::None => {}
            Act::OpenPart(id) => return Outcome::OpenPart(id as u32),
            Act::EditNode(part, node) => return Outcome::EditNode(part as u32, node),
            Act::ToggleExpand(id) => self.toggle_expand(id),
            Act::Connect => {
                let ports = self.selection_ports();
                if ports.len() == 1 {
                    self.start_wiring_from(ports[0]);
                } else if ports.len() > 1 {
                    self.ready_menu = self.connect_port_menu(&ports);
                }
            }
            Act::Wires => self.ready_menu = self.wires_menu(),
            Act::ConnectLane => self.ready_menu = self.lane_menu_start(),
            Act::Keys => return Outcome::Keys(String::new()),
            Act::Power(node, off) => self.edit("graph.enable", json!({"node": node, "enabled": off})),
            Act::Remove(part, node) => {
                self.routed = None;
                self.stop = None;
                if part != 0 {
                    self.out.push((Request::Edit, "parts.removeNode", json!({"part": part, "node": node})));
                }
                self.edit("graph.remove", json!({"node": node, "userWires": "reconnect"}));
            }
            Act::Window(node) => {
                let title = self.g.node(node).map(|n| n.name.clone()).unwrap_or_default();
                self.out.push((Request::Edit, "window.show", json!({"node": node, "show": true, "title": title})));
            }
            Act::DisconnectLane(node, lane) => self.disconnect_lane(node, lane),
            Act::WireOn(w) => {
                let on = self.wire_of(w).is_some_and(|w| w.enabled);
                self.set_wire_on(w, !on);
            }
            Act::WireLevel(_) | Act::WireChannel(_) => self.editing = !self.editing,
            Act::WireAudioChannels(w) => self.cycle_audio_channels(w),
            Act::WireMute(w) => self.mix(w, |w| w.mute = !w.mute),
            Act::WireSolo(w) => self.mix(w, |w| w.solo = !w.solo),
            Act::InsertPluginOnWire(w) => {
                let notes = self.wire_of(w).is_some_and(|x| x.notes);
                return Outcome::InsertPluginOnWire(w, notes);
            }
            Act::Disconnect(w) => {
                self.selected_wire = None;
                self.stop = None;
                self.edit("wires.disconnect", json!({"wire": w}));
            }
            Act::ToggleOutputMirror(port, mirror_main) => {
                self.said.clear();
                let mode = if mirror_main { "mirrorMain" } else { "independent" };
                self.out.push((Request::Edit, "audio.outputMirrors", json!({"port": port, "mode": mode})));
                if let Some(p) = self.g.outputs.iter_mut().find(|p| p.id == port) {
                    p.mirror_main = mirror_main;
                }
                if mirror_main {
                    self.shown_outputs.remove(&port);
                    self.routed = None;
                    self.stop = None;
                }
                self.dirty = true;
            }
            Act::RouteOutputTo(from_port, to_port) => {
                self.said.clear();
                if to_port > 0 {
                    if let Some(p) = self.g.outputs.iter_mut().find(|p| p.id == to_port) {
                        if p.mirror_main {
                            p.mirror_main = false;
                            self.out.push((Request::Edit, "audio.outputMirrors", json!({"port": to_port, "mode": "independent"})));
                        }
                    }
                    self.shown_outputs.insert(to_port);
                }
                let mut rerouted_parts: BTreeSet<u64> = BTreeSet::new();
                let mut user_wires: Vec<(u64, u64, u64)> = vec![];
                for w in &self.g.wires {
                    if !w.notes && w.to == GRAPH_OUTPUT && w.to_port == from_port {
                        if let Some(pid) = w.part {
                            rerouted_parts.insert(pid);
                        } else {
                            user_wires.push((w.id, w.from, w.from_port));
                        }
                    }
                }
                for pid in rerouted_parts {
                    self.out.push((Request::Edit, "parts.output", json!({"part": pid, "port": to_port})));
                }
                for (wid, from, from_port) in user_wires {
                    self.out.push((Request::Edit, "wires.disconnect", json!({"wire": wid})));
                    self.out.push((Request::Edit, "wires.connect", json!({"kind": "audio", "from": from, "to": GRAPH_OUTPUT, "fromPort": from_port, "toPort": to_port})));
                }
                self.out.push((Request::Edit, "graph.commit", json!({})));
                self.routed = None;
                self.stop = None;
            }
        }
        Outcome::Stay
    }

    /// The cell at `(row, cell)` of the whole panel.
    fn cell_at(&self, row: usize, cell: usize) -> Option<PCell> {
        self.packed(self.panel_units()).get(row)?.cells.get(cell).cloned()
    }

    /// The dial on the value being changed: a wire's level (a fortieth a click) or its channel.
    fn step_value(&mut self, by: i64) {
        let Some(Stop::Panel(r, c)) = self.stop else { return };
        let Some(cell) = self.cell_at(r, c) else { return };
        match cell.act {
            Act::WireLevel(w) => {
                let was = self.wire_of(w).map_or(1., |w| w.level);
                let level = (((was + 0.025 * by as f64).clamp(0., 1.)) * 1000.).round() / 1000.;
                if (level - was).abs() > f64::EPSILON {
                    self.mix(w, |w| w.level = level);
                }
            }
            Act::WireChannel(w) => {
                let was = zone_channel(&self.wire_of(w).map_or(vec![], |w| w.zones.clone())).max(0);
                let to = (was + by).clamp(0, 16);
                if to != was {
                    self.set_channel(w, to);
                }
            }
            _ => {}
        }
    }

    /// What a press on a place of the canvas does: choose a plugin, end or part (again: let go of it).
    fn press_pick(&mut self, pick: Pick) -> Outcome {
        self.selected_wire = None;
        self.wiring_from = None;
        match pick {
            Pick::Control(_) => return Outcome::Controls,
            Pick::Frame(i) | Pick::Box(i) => {
                let Some(b) = self.layout.boxes.get(i).cloned() else { return Outcome::Stay };
                if b.kind == BoxKind::Node {
                    let again = self.routed == Some((b.node, b.port));
                    self.routed = (!again).then_some((b.node, b.port));
                    self.routed_part = 0;
                    self.panel_first = 0;
                    if !again {
                        self.ask_lane_names();
                    }
                } else {
                    self.routed_part = if self.routed_part == b.part { 0 } else { b.part };
                    self.routed = None;
                    self.panel_first = 0;
                }
            }
        }
        Outcome::Stay
    }

    /// A tap on the chevron of a part's box or frame: it expands or collapses.
    fn toggle_expand(&mut self, part: u64) {
        if self.collapsed && !self.expanded.remove(&part) {
            self.expanded.insert(part);
        }
        self.dirty = true;
    }

    fn press_tool(&mut self, t: usize) -> Outcome {
        match t {
            0 => {
                self.ready_menu = Some(self.add_menu());
            }
            1 => {
                self.collapsed = !self.collapsed;
                self.expanded.clear();
                self.dirty = true;
                crate::settings::keep_routing_collapsed(self.collapsed);
            }
            2 => {
                self.meters_on = !self.meters_on;
                self.peaks.clear();
            }
            _ => {
                self.mod_on = !self.mod_on;
            }
        }
        Outcome::Stay
    }

    /// What a press on `stop` does.
    fn press(&mut self, stop: Stop) -> Outcome {
        match stop {
            Stop::Canvas(i) => {
                if let Some(p) = self.order.get(i).copied() {
                    return self.press_pick(p);
                }
            }
            Stop::Port(target_idx) => {
                if let Some(from_idx) = self.wiring_from.take() {
                    self.connect_ports_by_index(from_idx, target_idx);
                    self.stop = None;
                }
            }
            Stop::Panel(r, c) => {
                if let Some(cell) = self.cell_at(r, c) {
                    return self.press_cell(cell.act);
                }
            }
            Stop::Zoom(i) => self.zoom_action(i),
        }
        Outcome::Stay
    }

    /// Zoom in (0), Zoom out (1) or Fit (2): the drawing's scale steps by a fifth over the theme's, or fits the
    /// whole graph to the canvas (Fit). Zoom in and out hold the graph place under the view's center so the view
    /// does not jump from a panned position; Fit shows all of it. The cursor stays on the button.
    fn zoom_action(&mut self, which: usize) {
        let Some(ui) = self.ui.upgrade() else { return };
        let fs = f64::from(ui.global::<Theme>().get_font_scale()).max(1.);
        let (cw, ch) = self.canvas();
        let (lw, lh) = self.layout_size();
        let old_scale = self.scale;
        let origin = (((cw - lw * old_scale) / 2.).max(0.), ((ch - lh * old_scale) / 2.).max(0.));
        let view = ui.global::<RoutingState>();
        // The graph place under the view's center, held as the scale changes.
        let center = (
            (f64::from(view.get_pan_x()) + cw / 2. - origin.0) / old_scale,
            (f64::from(view.get_pan_y()) + ch / 2. - origin.1) / old_scale,
        );
        match which {
            0 => self.zoom = (self.zoom * 1.25).min(4.),
            1 => self.zoom = (self.zoom / 1.25).max(0.25),
            // Fit: a graph larger than the canvas shrinks down to it; a smaller one returns to the designed size.
            _ => {
                let fit = (cw / lw).min(ch / lh);
                self.zoom = if fit >= fs { 1. } else { (fit / fs).max(0.05) };
                view.set_pan_x(0.);
                view.set_pan_y(0.);
            }
        }
        let new_scale = fs * self.zoom;
        if which <= 1 {
            let origin = (((cw - lw * new_scale) / 2.).max(0.), ((ch - lh * new_scale) / 2.).max(0.));
            let (content_w, content_h) = (cw.max(lw * new_scale), ch.max(lh * new_scale));
            let pan = ((center.0 * new_scale + origin.0 - cw / 2.).clamp(0., content_w - cw),
                       (center.1 * new_scale + origin.1 - ch / 2.).clamp(0., content_h - ch));
            view.set_pan_x(pan.0 as f32);
            view.set_pan_y(pan.1 as f32);
        }
        self.followed = None; // the view follows the cursor again under the new scale
        self.show();
    }

    /// A press on a zoom button by touch.
    pub fn zoom_press(&mut self, which: i32) {
        self.touched();
        self.zoom_action(which.max(0) as usize);
    }

    // The cursor.

    fn stops(&self) -> Vec<Stop> {
        let mut v: Vec<Stop> = (0..self.order.len()).map(Stop::Canvas).collect();
        v.extend(self.panel_stops().into_iter().map(|(r, c)| Stop::Panel(r, c)));
        // The zoom buttons, after the panel: the dial goes on from the last cell to them.
        v.extend((0..3).map(Stop::Zoom));
        v
    }

    /// The cursor `by` places along the dial, over the buttons, the boxes and the panel in one list.
    fn dial(&mut self, by: i64) {
        let stops = self.stops();
        let at = match self.stop.and_then(|s| stops.iter().position(|x| *x == s)) {
            Some(at) => (at as i64 + by).clamp(0, stops.len() as i64 - 1) as usize,
            None => stops.iter().position(|s| matches!(s, Stop::Canvas(_))).unwrap_or(0), // the first move shows it on the first box
        };
        self.stop = stops.get(at).copied();
    }

    /// The left knob: over the canvas's places, as far as the first and the last.
    fn along_canvas(&mut self, by: i64) {
        if self.order.is_empty() {
            return;
        }
        self.stop = Some(Stop::Canvas(match self.stop {
            Some(Stop::Canvas(i)) => (i as i64 + by).clamp(0, self.order.len() as i64 - 1) as usize,
            _ => 0,
        }));
    }

    /// The right knob: over the panel's cells.
    fn along_panel(&mut self, by: i64) {
        let stops = self.panel_stops();
        if stops.is_empty() {
            return;
        }
        let at = match self.stop {
            Some(Stop::Panel(r, c)) => stops.iter().position(|s| *s == (r, c)).map_or(0, |a| (a as i64 + by).clamp(0, stops.len() as i64 - 1) as usize),
            _ => 0,
        };
        self.stop = Some(Stop::Panel(stops[at].0, stops[at].1));
    }

    /// An arrow across the canvas: the nearest place in the column to the left (-1) or right (1).
    fn across(&mut self, dx: i64) {
        let Some(Stop::Canvas(i)) = self.stop else { return self.along_canvas(0) };
        let center = |p: &Pick| match p {
            Pick::Frame(i) | Pick::Box(i) => self.layout.boxes.get(*i).map(|b| (f64::from(b.bounds.x) + f64::from(b.bounds.w) / 2., f64::from(b.bounds.y) + f64::from(b.bounds.h) / 2.)),
            Pick::Control(i) => self.layout.controls.get(*i).map(|c| (f64::from(c.bounds.x) + f64::from(c.bounds.w) / 2., f64::from(c.bounds.y) + f64::from(c.bounds.h) / 2.)),
        };
        let Some(here) = self.order.get(i).and_then(center) else { return };
        let mut best: Option<(f64, usize)> = None;
        for (k, p) in self.order.iter().enumerate() {
            let Some(c) = center(p) else { continue };
            if (dx > 0 && c.0 <= here.0 + 1.) || (dx < 0 && c.0 >= here.0 - 1.) {
                continue;
            }
            let score = (c.0 - here.0).abs() * 4. + (c.1 - here.1).abs();
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, k));
            }
        }
        if let Some((_, k)) = best {
            self.stop = Some(Stop::Canvas(k));
        }
    }

    /// The cursor is on the first stop: moving up leaves for the top bar's actions.
    pub fn at_top(&self) -> bool {
        self.wiring_from.is_none() && self.stop == self.stops().first().copied() && !self.editing
    }

    /// Step through compatible target ports while in wiring-target mode.
    fn step_wiring_target(&mut self, by: i64) {
        let Some(from_idx) = self.wiring_from else { return };
        let targets = self.compatible_targets(from_idx);
        if targets.is_empty() {
            self.stop = None;
            return;
        }
        let at = match self.stop {
            Some(Stop::Port(p)) => targets.iter().position(|t| *t == p).map_or(0, |i| (i as i64 + by).clamp(0, targets.len() as i64 - 1) as usize),
            _ => 0,
        };
        self.stop = Some(Stop::Port(targets[at]));
    }

    /// What the screen's first and last knobs do here (issue #473).
    pub fn knobs(&self) -> [&'static str; 2] {
        if self.editing { ["Value"; 2] } else { ["↔", "↕"] }
    }

    /// A navigation action.
    pub fn act(&mut self, action: Action) -> Outcome {
        if self.wiring_from.is_none() {
            self.said.clear();
        }
        let pane = |p: Option<u8>, touched: u8| p.map_or(touched, |p| p.min(1));
        match action {
            Action::Move { pane: p, by } => {
                if self.wiring_from.is_some() {
                    self.step_wiring_target(i64::from(by));
                } else if self.editing {
                    self.step_value(i64::from(by));
                } else {
                    let to = pane(p, self.touched);
                    if p.is_some() {
                        self.touched = to;
                        if to == 0 { self.along_canvas(i64::from(by)) } else { self.along_panel(i64::from(by)) }
                    } else {
                        self.dial(i64::from(by));
                    }
                }
            }
            Action::Arrow { dx, dy } => {
                if self.wiring_from.is_some() {
                    self.step_wiring_target(i64::from(if dx != 0 { dx } else { dy }));
                } else if self.editing {
                    self.step_value(i64::from(if dx != 0 { dx } else { dy }));
                } else if dx != 0 && matches!(self.stop, Some(Stop::Canvas(_))) {
                    self.across(i64::from(dx));
                } else {
                    self.dial(i64::from(if dy != 0 { dy } else { dx }));
                }
            }
            Action::Page(by) => {
                if !self.editing && self.wiring_from.is_none() {
                    self.turn_panel(by);
                }
            }
            Action::End(by) => {
                if !self.editing && self.wiring_from.is_none() {
                    let stops = self.stops();
                    self.stop = if by < 0 { stops.first().copied() } else { stops.last().copied() };
                }
            }
            Action::Confirm(_) => {
                if let Some(stop) = self.stop {
                    let outcome = self.press(stop);
                    self.show();
                    return outcome;
                }
            }
            Action::Reset => {}
            Action::Cancel(_) => {
                if self.wiring_from.is_some() {
                    self.wiring_from = None;
                    self.stop = None;
                    self.said.clear();
                } else if self.editing {
                    self.editing = false;
                } else if self.stop.is_some() {
                    self.stop = None;
                } else {
                    return Outcome::Back;
                }
            }
        }
        self.show();
        Outcome::Stay
    }

    /// A view of the panel towards its start (-1) or end (1).
    pub fn turn_panel(&mut self, by: i32) {
        let per = self.ui.upgrade().map_or(1, |ui| ui.global::<RoutingState>().get_panel_rows().max(1)) as usize;
        let rows = self.packed(self.panel_units()).len();
        let views = rows.div_ceil(per).max(1);
        let to = ((self.panel_first / per) as i64 + i64::from(by)).clamp(0, views as i64 - 1) as usize;
        self.panel_first = to * per;
        if let Some(Stop::Panel(..)) = self.stop {
            let stops = self.panel_stops();
            if let Some(s) = stops.iter().find(|s| s.0 >= self.panel_first) {
                self.stop = Some(Stop::Panel(s.0, s.1));
            }
        }
        self.show();
    }

    // Touch.

    fn touched(&mut self) {
        self.stop = None;
        self.editing = false;
    }

    /// A tap on a box (`kind` 0 a frame, 1 a plugin, end or part, 2 a control) of that list.
    pub fn tap(&mut self, kind: i32, index: i32) -> Outcome {
        self.touched();
        let at = index.max(0) as usize;
        let pick = match kind {
            0 => self.frame_ids.get(at).map(|i| Pick::Frame(*i)),
            1 => self.box_ids.get(at).map(|i| Pick::Box(*i)),
            _ => (at < self.layout.controls.len()).then_some(Pick::Control(at)),
        };
        let outcome = pick.map_or(Outcome::Stay, |p| self.press_pick(p));
        self.show();
        outcome
    }

    /// A tap on the chevron of a frame (kind 0) or a part's box (kind 1).
    pub fn tap_chevron(&mut self, kind: i32, index: i32) {
        self.touched();
        let at = index.max(0) as usize;
        let id = if kind == 0 { self.frame_ids.get(at) } else { self.box_ids.get(at) };
        if let Some(part) = id.and_then(|i| self.layout.boxes.get(*i)).map(|b| b.part).filter(|p| *p != 0) {
            self.toggle_expand(part);
        }
        self.show();
    }

    pub fn tap_tool(&mut self, i: i32) -> Outcome {
        self.touched();
        let outcome = self.press_tool(i.max(0) as usize);
        self.show();
        outcome
    }

    fn panel_row_of(&self, row: i32) -> usize {
        self.panel_first + row.max(0) as usize
    }

    /// A tap on cell `cell` of the view's row `row`.
    pub fn tap_cell(&mut self, row: i32, cell: i32) -> Outcome {
        self.touched();
        let outcome = match self.cell_at(self.panel_row_of(row), cell.max(0) as usize) {
            Some(PCell { act: Act::WireChannel(w), .. }) => {
                // A tap on the channel steps it round: any, 1 to 16, any.
                let was = zone_channel(&self.wire_of(w).map_or(vec![], |w| w.zones.clone())).max(0);
                self.set_channel(w, (was + 1) % 17);
                Outcome::Stay
            }
            Some(PCell { act: Act::WireLevel(_), .. }) => Outcome::Stay,
            Some(c) => self.press_cell(c.act),
            None => Outcome::Stay,
        };
        self.show();
        outcome
    }

    /// The level slider of a source moved to `place` of its length.
    pub fn level(&mut self, row: i32, cell: i32, place: f32) {
        self.touched();
        if let Some(PCell { act: Act::WireLevel(w), .. }) = self.cell_at(self.panel_row_of(row), cell.max(0) as usize) {
            let level = (f64::from(place) * 1000.).round() / 1000.;
            if self.wire_of(w).is_some_and(|x| (x.level - level).abs() > f64::EPSILON) {
                self.mix(w, |w| w.level = level);
            }
        }
        self.show();
    }

    pub fn hold(&mut self, row: i32, cell: i32, down: bool) {
        self.held = if down {
            match self.cell_at(self.panel_row_of(row), cell.max(0) as usize) {
                Some(PCell { act: Act::WireLevel(w), .. }) => Some(w),
                _ => None,
            }
        } else {
            None
        };
    }

    /// Where each drawn audio wire leaves and enters, in the pixels of the canvas, with its id, for tests.
    #[cfg(test)]
    pub fn wire_ends(&self) -> Vec<WireEnds> {
        self.layout.paths.iter().filter(|p| p.points.len() >= 2 && !self.g.wires[p.wire].notes).map(|p| (self.g.wires[p.wire].id, self.px(p.points[0]), self.px(*p.points.last().unwrap()), wires::wire_channels(&self.g.wires[p.wire], &self.g) as usize)).collect()
    }

    /// A canvas content pixel on wire `wire_id`, for click-on-wire tests.
    #[cfg(test)]
    pub fn wire_point(&self, wire_id: u64) -> Option<(f32, f32)> {
        self.wire_hit_paths.iter().find(|(id, _)| *id == wire_id).map(|(_, poly)| {
            let m = polyline_midpoint(poly);
            (m.0 as f32, m.1 as f32)
        })
    }

    /// Index of a port in `layout.ports` (and `RoutingState.ports`) matching `(node, is_input, notes)`, for tests.
    #[cfg(test)]
    pub fn port_index(&self, node: u64, is_input: bool, notes: bool) -> Option<usize> {
        self.layout.ports.iter().position(|p| p.node == node && p.is_input == is_input && p.kind.is_notes() == notes)
    }

    /// Index of a collapsed part's port in `layout.ports` matching `(part, is_input, notes)`, for tests.
    #[cfg(test)]
    pub fn part_port_index(&self, part: u64, is_input: bool, notes: bool) -> Option<usize> {
        self.layout.ports.iter().position(|p| p.part == part && p.is_input == is_input && p.kind.is_notes() == notes)
    }

    /// A tap on the canvas background or on a wire (#1012): hit-tests wires first, otherwise clears selection/wiring mode.
    pub fn canvas_tapped(&mut self, x: f32, y: f32) {
        self.touched();
        let pt = (f64::from(x), f64::from(y));
        let threshold = 12. * self.scale.max(1.);
        let hit = self.wire_hit_paths.iter()
            .map(|(id, poly)| {
                let user = self.wire_of(*id).is_some_and(|w| w.part.is_none());
                (*id, dist_to_polyline(pt, poly), user)
            })
            .filter(|(_, d, _)| *d <= threshold)
            .min_by(|a, b| {
                if (a.1 - b.1).abs() <= 1.5 {
                    b.2.cmp(&a.2).then_with(|| a.1.total_cmp(&b.1))
                } else {
                    a.1.total_cmp(&b.1)
                }
            })
            .map(|(id, _, _)| id);
        self.wiring_from = None;
        self.said.clear();
        if let Some(wid) = hit {
            let again = self.selected_wire == Some(wid);
            self.selected_wire = (!again).then_some(wid);
            self.routed = None;
            self.routed_part = 0;
            self.panel_first = 0;
        } else {
            self.selected_wire = None;
            self.routed = None;
            self.routed_part = 0;
        }
        self.show();
    }

    /// Find the closest compatible, not-yet-connected target port within hit radius of canvas content position `pos`.
    fn snap_target_port(&self, from_idx: usize, pos: (f64, f64)) -> Option<usize> {
        let from = self.layout.ports.get(from_idx)?;
        let radius = 24. * self.scale.max(1.);
        self.layout.ports.iter().enumerate()
            .filter(|(i, p)| *i != from_idx && self.can_connect(from, p))
            .map(|(i, p)| {
                let (px, py) = self.px(p.pos);
                (i, (px - pos.0).hypot(py - pos.1))
            })
            .filter(|(_, d)| *d <= radius)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Pointer pressed on a port jack: begins a drag-to-wire gesture (or tap if released without dragging).
    pub fn port_down(&mut self, index: i32, x: f32, y: f32) {
        self.touched();
        let idx = index.max(0) as usize;
        if idx >= self.layout.ports.len() {
            return;
        }
        let pos = (f64::from(x), f64::from(y));
        self.drag = Some(DragWire { from_port: idx, start: pos, pos, moved: false, hovered: None });
        self.show();
    }

    /// Pointer moved while dragging from a port jack: updates the live rubber-band wire and hovered target.
    pub fn port_move(&mut self, _index: i32, x: f32, y: f32) {
        let pos = (f64::from(x), f64::from(y));
        let Some(mut d) = self.drag.take() else { return };
        d.pos = pos;
        if (d.pos.0 - d.start.0).hypot(d.pos.1 - d.start.1) > 6. {
            d.moved = true;
        }
        if d.moved {
            d.hovered = self.snap_target_port(d.from_port, d.pos);
        }
        self.drag = Some(d);
        self.show();
    }

    /// Pointer released from a port jack: completes drag-to-wire if dragged onto a compatible port,
    /// otherwise performs tap-to-wire.
    pub fn port_up(&mut self, index: i32, x: f32, y: f32) {
        let drag = self.drag.take();
        if let Some(d) = drag.filter(|d| d.moved) {
            let pos = (f64::from(x), f64::from(y));
            if let Some(target) = self.snap_target_port(d.from_port, pos).or(d.hovered) {
                self.connect_ports_by_index(d.from_port, target);
                self.wiring_from = None;
            }
            self.show();
        } else {
            self.tap_port(index);
        }
    }

    /// Pointer drag canceled: clears active drag state cleanly.
    pub fn port_cancel(&mut self) {
        self.drag = None;
        self.show();
    }

    /// Tap on a port jack: enters wiring-target mode, or connects if already in wiring-target mode and compatible.
    pub fn tap_port(&mut self, index: i32) {
        self.touched();
        let idx = index.max(0) as usize;
        if idx >= self.layout.ports.len() {
            return;
        }
        if let Some(from_idx) = self.wiring_from {
            if from_idx == idx {
                self.wiring_from = None;
                self.said.clear();
            } else if self.layout.ports.get(from_idx).is_some_and(|a| self.can_connect(a, &self.layout.ports[idx])) {
                self.connect_ports_by_index(from_idx, idx);
                self.wiring_from = None;
            } else {
                self.wiring_from = Some(idx);
                self.said = "Select a highlighted port to connect".into();
            }
        } else {
            self.wiring_from = Some(idx);
            self.selected_wire = None;
            self.said = "Select a highlighted port to connect".into();
        }
        self.show();
    }

    /// The cursor drops when the screen goes.
    pub fn hidden(&mut self) {
        self.stop = None;
        self.editing = false;
        self.held = None;
        self.wiring_from = None;
        self.drag = None;
        self.said.clear();
        self.show();
    }

    /// Shown: the sizes may have changed while it was not.
    pub fn shown(&mut self) {
        self.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(channels: Option<u64>) -> Value {
        let mut z = json!({"keys": [0, 127], "velocities": [0, 1], "channels": 65535, "transpose": 0, "curve": 1, "fixedVelocity": 0});
        if let Some(c) = channels {
            z["channels"] = json!(c);
        } else {
            z.as_object_mut().unwrap().remove("channels");
        }
        z
    }

    #[test]
    fn two_trims_and_rounds() {
        assert_eq!(two(0.0), "0");
        assert_eq!(two(12.34), "12.34");
        assert_eq!(two(12.30), "12.3");
        assert_eq!(two(-5.0), "-5");
        assert_eq!(two(100.0), "100");
    }

    #[test]
    fn num_gives_a_pair() {
        assert_eq!(num(3.0, 7.0), "3 7");
        assert_eq!(num(-1.5, 0.0), "-1.5 0");
    }

    #[test]
    fn wire_commands_need_two_points() {
        assert_eq!(wire_commands(&[], 1, 10., None), "");
        assert_eq!(wire_commands(&[(5., 5.)], 1, 10., None), "");
    }

    #[test]
    fn wire_commands_single_line_one_cubic_per_pair() {
        // A straight run: the control points sit at the middle in x, on each end's height.
        assert_eq!(wire_commands(&[(0., 0.), (100., 0.)], 1, 10., None), "M 0 0 C 50 0 50 0 100 0");
        assert_eq!(wire_commands(&[(0., 0.), (100., 50.)], 1, 10., None), "M 0 0 C 50 0 50 50 100 50");
        // A longer path gets one cubic per pair of points, still one move.
        let g = wire_commands(&[(0., 0.), (50., 50.), (100., 0.)], 1, 10., None);
        assert_eq!(g, "M 0 0 C 25 0 25 50 50 50 C 75 50 75 0 100 0");
        assert_eq!(g.matches(" M ").count(), 0);
    }

    #[test]
    fn wire_commands_bus_is_a_line_per_channel() {
        let g = wire_commands(&[(0., 0.), (100., 0.)], 2, 10., None);
        assert_eq!(g.matches("M ").count(), 2);
        let seven = wire_commands(&[(0., 0.), (100., 0.)], 7, 10., None);
        assert_eq!(seven.matches("M ").count(), 7);
    }

    #[test]
    fn wire_commands_dash_keeps_drawing_marks() {
        let g = wire_commands(&[(0., 0.), (200., 0.)], 1, 10., Some((3., 2.)));
        // Short dashes: more than one draw, so more than one move.
        assert!(g.matches("M ").count() > 1);
        assert!(!g.is_empty());
    }

    #[test]
    fn rounded_empty_or_one_point() {
        assert_eq!(rounded(&[], 4.), "");
        assert_eq!(rounded(&[(10., 10.)], 4.), "M 10 10");
    }

    #[test]
    fn rounded_straight_line_is_a_line() {
        assert_eq!(rounded(&[(0., 0.), (100., 0.)], 4.), "M 0 0 L 100 0");
    }

    #[test]
    fn rounded_rounds_a_corner_with_quadratics() {
        // A right-angle corner: the joins move radius toward each neighbor and the corner itself stays.
        assert_eq!(rounded(&[(0., 0.), (50., 50.), (100., 0.)], 4.), "M 0 0 L 47.17 47.17 Q 50 50 52.83 47.17 L 100 0");
    }

    #[test]
    fn zone_channel_names_a_channel_any_or_several() {
        assert_eq!(zone_channel(&[]), 0);
        assert_eq!(zone_channel(&[zone(Some(65535))]), 0);
        assert_eq!(zone_channel(&[zone(Some(1))]), 1);
        assert_eq!(zone_channel(&[zone(Some(1 << 15))]), 16);
        assert_eq!(zone_channel(&[zone(Some(1)), zone(Some(2))]), -1);
        // A mask of two channels is several, not one.
        assert_eq!(zone_channel(&[zone(Some(3))]), -1);
        // A zone with no channels field defaults to any.
        assert_eq!(zone_channel(&[zone(None)]), 0);
    }

    #[test]
    fn set_zone_channel_sets_and_dedups() {
        // Empty is left alone when asking for any.
        assert_eq!(set_zone_channel(&[], 0), Vec::<Value>::new());
        // A named channel creates a zone to carry it, one that reads back as that channel.
        let made = set_zone_channel(&[], 3);
        assert_eq!(made.len(), 1);
        assert_eq!(zone_channel(&made), 3);
        // Identical zones collapse to one.
        let two = set_zone_channel(&[zone(Some(1)), zone(Some(1))], 5);
        assert_eq!(two.len(), 1);
        assert_eq!(zone_channel(&two), 5);
        // A single channel-1 zone, the default, is dropped when asking for any.
        assert_eq!(set_zone_channel(&[zone(Some(1))], 0), Vec::<Value>::new());
    }

    #[test]
    fn follow_holds_the_stretch_or_moves_the_least() {
        // Already inside the window: the pan is left alone.
        assert_eq!(follow(20., 100., 10., 100., 5.), 20.);
        // Starts to the left of the window: up to its start, minus the margin.
        assert_eq!(follow(20., 10., 10., 100., 5.), 5.);
        // Runs past the window's right edge: the least move that brings its end in.
        assert_eq!(follow(0., 200., 10., 50., 5.), 165.);
        // Longer than the window: to the stretch's start.
        assert_eq!(follow(0., 200., 100., 50., 5.), 195.);
    }

    #[test]
    fn sync_grows_shrinks_and_changes_only_what_moved() {
        let model = VecModel::from(vec![1, 2, 3]);
        let mut last = vec![1, 2, 3];
        // Fewer rows: the tail is dropped; a changed row is rewritten.
        sync(&model, &mut last, vec![1, 9], |p| *p);
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0), Some(1));
        assert_eq!(model.row_data(1), Some(9));
        assert_eq!(last, vec![1, 9]);
        // More rows than the model has: the new tail is added.
        sync(&model, &mut last, vec![7, 8, 9], |p| *p);
        assert_eq!(model.row_count(), 3);
        assert_eq!(model.row_data(2), Some(9));
        assert_eq!(last, vec![7, 8, 9]);
    }

    #[test]
    fn add_io_menu_midi_and_output_toggle_and_route_to_main() {
        let mut s = crate::tests::Screen::sized(1280, 900);
        let mut r = Screen::new(&s.ui);
        let g = json!({
            "audioInputs": [],
            "audioOutputs": [
                {"id": 0, "name": "Main", "channels": 2, "mirrorMain": false},
                {"id": 1, "name": "Sub", "channels": 2, "mirrorMain": true}
            ],
            "usbOutput": {"channel": 0, "present": true},
            "nodes": [
                {"id": 1, "name": "Piano", "audioInputs": [], "audioOutputs": [{"id": 0, "name": "Out", "channels": 2}], "noteInputs": 1, "noteOutputs": 0},
                {"id": 8, "name": "Click", "audioInputs": [], "audioOutputs": [{"id": 0, "name": "Out", "channels": 2}], "noteInputs": 0, "noteOutputs": 0}
            ],
            "parts": [
                {"id": 10, "name": "Keys", "chain": [1], "input": {"kind": "notes", "devices": [], "zones": [{"channels": 1 << 1, "keys": [36, 59]}]}}
            ],
            "wires": [
                {"id": 1, "kind": "notes", "owner": "part", "part": 10, "from": GRAPH_INPUT, "to": 1, "fromPort": 0, "toPort": 0},
                {"id": 2, "kind": "audio", "owner": "part", "part": 10, "from": 1, "to": GRAPH_OUTPUT, "fromPort": 0, "toPort": 0}
            ]
        });
        r.status(&json!({"failures": [], "midiInputs": [{"kind": "usb", "name": "KeyLab 61"}]}));
        r.graph(&g);
        s.frame();

        // Main shows +Sub, +USB; Sub is hidden because mirrorMain is true.
        let state = s.ui.global::<RoutingState>();
        assert!(state.get_boxes().iter().any(|b| b.name == "Main" && b.detail == "Output · +Sub, +USB"));
        assert!(!state.get_boxes().iter().any(|b| b.name == "Sub"));
        // Note wire carries compact zone tag "Ch 2 · C2–B3".
        assert!(state.get_wires().iter().any(|w| w.label == "Ch 2 · C2–B3"));

        // + Add menu offers Plugin…, MIDI Input… (with KeyLab 61), and Audio Output… (with Sub).
        assert_eq!(r.tap_tool(0), Outcome::Stay);
        let (title, items) = r.take_menu().expect("+ Add menu");
        assert_eq!(title, "Add");
        assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Plugin…", "MIDI Input…", "Audio Output…"]);
        let crate::menu::Kind::Sub(midi_children) = &items[1].kind else { panic!("MIDI Input… submenu") };
        let crate::menu::Kind::Choice(keylab_id) = midi_children.iter().find(|c| c.label == "KeyLab 61").expect("KeyLab 61 in MIDI Input…").kind else { panic!("choice") };
        assert_eq!(r.chosen(keylab_id), Outcome::Stay);
        assert!(state.get_boxes().iter().any(|b| b.name == "KeyLab 61" && b.detail == "MIDI in" && !b.unavailable));

        // Connecting KeyLab 61's Notes port to Part 10 sends parts.input preserving existing zones + graph.commit!
        let keylab_port = r.layout.ports.iter().position(|p| p.node == GRAPH_INPUT && wires::is_device_notes_port(p.port)).expect("KeyLab port");
        let keys_notes_in = r.part_port_index(10, true, true).expect("Keys notes input port");
        r.out.clear();
        r.tap_port(keylab_port as i32);
        r.tap_port(keys_notes_in as i32);
        let sent = std::mem::take(&mut r.out);
        assert_eq!(sent.iter().map(|o| o.1).collect::<Vec<_>>(), ["parts.input", "graph.commit"]);
        assert_eq!(sent[0].2["part"], json!(10));
        assert_eq!(sent[0].2["input"]["devices"], json!([{"kind": "usbNamed", "port": 0, "pattern": "KeyLab 61", "match": "equals"}]));
        assert_eq!(sent[0].2["input"]["zones"], json!([{"channels": 2, "keys": [36, 59]}]));

        // + Add -> Audio Output… -> Sub (Mirror Main) reveals Sub and sends audio.outputMirrors independent.
        r.tap_tool(0);
        let (_, items) = r.take_menu().expect("+ Add menu");
        let crate::menu::Kind::Sub(out_children) = &items[2].kind else { panic!("Audio Output… submenu") };
        let crate::menu::Kind::Choice(sub_id) = out_children.iter().find(|c| c.label.starts_with("Sub")).expect("Sub in Audio Output…").kind else { panic!("choice") };
        r.out.clear();
        assert_eq!(r.chosen(sub_id), Outcome::Stay);
        assert!(state.get_boxes().iter().any(|b| b.name == "Sub"));
        let sent = std::mem::take(&mut r.out);
        assert_eq!(sent.iter().map(|o| (o.1, o.2.clone())).collect::<Vec<_>>(), [("audio.outputMirrors", json!({"port": 1, "mode": "independent"}))]);

        // Sub is selected: bottom panel offers "Mirror Main" toggle button -> sends mirrorMain and hides Sub.
        let panel_labels: Vec<String> = state.get_panel().row_data(0).unwrap().cells.iter().map(|c| c.label.to_string()).collect();
        let mirror_idx = panel_labels.iter().position(|l| l == "Mirror Main").expect("Mirror Main button");
        r.tap_cell(0, mirror_idx as i32);
        let sent = std::mem::take(&mut r.out);
        assert_eq!(sent.iter().map(|o| (o.1, o.2.clone())).collect::<Vec<_>>(), [("audio.outputMirrors", json!({"port": 1, "mode": "mirrorMain"}))]);
        assert!(!state.get_boxes().iter().any(|b| b.name == "Sub"));

        // Unavailable output ghost block: 1-tap Route to Main reroutes Part 10 + loose wire 3 to Main (port 0).
        let g_unavail = json!({
            "audioInputs": [],
            "audioOutputs": [{"id": 0, "name": "Main", "channels": 2, "mirrorMain": false}],
            "nodes": [
                {"id": 1, "name": "Piano", "audioInputs": [], "audioOutputs": [{"id": 0, "name": "Out", "channels": 2}], "noteInputs": 1, "noteOutputs": 0},
                {"id": 8, "name": "Click", "audioInputs": [], "audioOutputs": [{"id": 0, "name": "Out", "channels": 2}], "noteInputs": 0, "noteOutputs": 0}
            ],
            "parts": [{"id": 10, "name": "Keys", "chain": [1]}],
            "wires": [
                {"id": 2, "kind": "audio", "owner": "part", "part": 10, "from": 1, "to": GRAPH_OUTPUT, "fromPort": 0, "toPort": 1, "unavailableOutput": true},
                {"id": 3, "kind": "audio", "owner": "user", "from": 8, "to": GRAPH_OUTPUT, "fromPort": 0, "toPort": 1, "unavailableOutput": true}
            ]
        });
        r.graph(&g_unavail);
        let sub_idx = state.get_boxes().iter().position(|b| b.name == "Sub" && b.detail == "Unavailable" && b.unavailable).expect("unavailable Sub ghost");
        r.tap(1, sub_idx as i32);
        let panel_labels: Vec<String> = state.get_panel().row_data(0).unwrap().cells.iter().map(|c| c.label.to_string()).collect();
        assert_eq!(panel_labels[0], "Route to Main");
        assert!(!panel_labels.contains(&"Connect".to_string()));
        r.out.clear();
        r.tap_cell(0, 0);
        let sent = std::mem::take(&mut r.out);
        assert_eq!(
            sent.iter().map(|o| (o.1, o.2.clone())).collect::<Vec<_>>(),
            [
                ("parts.output", json!({"part": 10, "port": 0})),
                ("wires.disconnect", json!({"wire": 3})),
                ("wires.connect", json!({"kind": "audio", "from": 8, "to": GRAPH_OUTPUT, "fromPort": 0, "toPort": 0})),
                ("graph.commit", json!({})),
            ]
        );
    }
}

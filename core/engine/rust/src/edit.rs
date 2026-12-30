// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's staged audio routes and the checks of its edits. Control
//! thread; what the edits ask of the plugins comes through the graph's facts callbacks.

use crate::route::Zone;
use std::collections::BTreeSet;
use std::ffi::c_void;

const GRAPH_INPUT: u32 = 0xFFFF_FFFE;
const GRAPH_OUTPUT: u32 = 0xFFFF_FFFF;
const RING_OUT_PORT: u32 = 0xFFFF_FFFE;
const RING_OUT_CHANNELS: u32 = 4;
const MAX_AUDIO_CONNECTIONS: usize = 4096; // Graph::maxAudioConnections
/// The live gains the graph fades its input's routes by where a Performance switch begins and ends them (GraphAudio::begin_block).
pub const INPUT_IN: u8 = 253;
pub const INPUT_OUT: u8 = 252;
const ZONE_CAPACITY: u32 = 8; // NoteZones::capacity

// The errors an edit gives: 0 none.
const NO_SOURCE: i32 = 1;
const SOURCE_NO_AUDIO: i32 = 2;
const SOURCE_NO_NOTES: i32 = 3;
const NO_DESTINATION: i32 = 4;
const DESTINATION_NO_AUDIO: i32 = 5;
const DESTINATION_NO_NOTES: i32 = 6;
const UNKNOWN_ENDPOINT: i32 = 7;
const CHANNEL_RANGE: i32 = 8;
const UNKNOWN_PORT: i32 = 9;
const GAIN: i32 = 10;
const ROUTE_LIMIT: i32 = 11;
const ZONES: i32 = 12;
const MIDI_CHANNEL: i32 = 13;
const HARMONY: i32 = 14;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct Endpoint {
    pub(crate) node: u32,
    pub(crate) port: u32,
    pub(crate) channel: u32,
}
/// oscairn_graph_route (AudioConnection's layout).
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Route {
    pub(crate) from: Endpoint,
    pub(crate) to: Endpoint,
    pub(crate) channels: u32,
    pub(crate) gain: f64,
    pub(crate) live: [u8; 4],
}
#[derive(Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub struct Port {
    pub id: u32,
    pub channels: u32,
}
#[repr(C)]
pub struct Facts {
    pub(crate) context: *mut c_void,
    pub(crate) exists: unsafe extern "C" fn(*mut c_void, u32) -> bool,
    pub(crate) ports: unsafe extern "C" fn(*mut c_void, u32, bool, *mut Port, u32) -> u32,
    pub(crate) main_ports: unsafe extern "C" fn(*mut c_void, u32, bool, *mut u32, u32) -> u32,
    pub(crate) rings_out: unsafe extern "C" fn(*mut c_void, u32) -> bool,
    pub(crate) channels: unsafe extern "C" fn(*mut c_void, u32, bool) -> u32,
    pub(crate) retiring: unsafe extern "C" fn(*mut c_void, u32) -> bool,
    pub(crate) note_ports: unsafe extern "C" fn(*mut c_void, u32, bool) -> u32,
}
#[repr(C)]
pub struct Tap {
    pub(crate) key: u32,
    pub(crate) from: u32,
    pub(crate) destination: u64,
}
#[repr(C)]
pub struct Harmony {
    pub(crate) key: u32,
    pub(crate) input: bool,
    pub(crate) zones: *const Zone,
    pub(crate) zone_count: u32,
}

// The graph's answers; each callback is the graph's own, safe to call with any node.
impl Facts {
    fn exists(&self, node: u32) -> bool {
        // SAFETY: slice's contract for the facts.
        unsafe { (self.exists)(self.context, node) }
    }
    fn rings_out(&self, node: u32) -> bool {
        // SAFETY: as above.
        unsafe { (self.rings_out)(self.context, node) }
    }
    fn channels(&self, node: u32, outputs: bool) -> u32 {
        // SAFETY: as above.
        unsafe { (self.channels)(self.context, node, outputs) }
    }
    pub(crate) fn retiring(&self, node: u32) -> bool {
        // SAFETY: as above.
        unsafe { (self.retiring)(self.context, node) }
    }
    fn note_ports(&self, node: u32, outputs: bool) -> u32 {
        // SAFETY: as above.
        unsafe { (self.note_ports)(self.context, node, outputs) }
    }
    fn ports(&self, node: u32, outputs: bool) -> Vec<Port> {
        let mut ports = vec![Port::default(); 16];
        // SAFETY: as above; `ports` has room for the count given.
        let mut n = unsafe { (self.ports)(self.context, node, outputs, ports.as_mut_ptr(), ports.len() as u32) } as usize;
        if n > ports.len() {
            ports.resize(n, Port::default());
            // SAFETY: as above.
            n = unsafe { (self.ports)(self.context, node, outputs, ports.as_mut_ptr(), n as u32) } as usize;
        }
        ports.truncate(n);
        ports
    }
    fn main_ports(&self, node: u32, input: bool) -> Vec<u32> {
        let mut ids = vec![0u32; 16];
        // SAFETY: as above; `ids` has room for the count given.
        let mut n = unsafe { (self.main_ports)(self.context, node, input, ids.as_mut_ptr(), ids.len() as u32) } as usize;
        if n > ids.len() {
            ids.resize(n, 0);
            // SAFETY: as above.
            n = unsafe { (self.main_ports)(self.context, node, input, ids.as_mut_ptr(), n as u32) } as usize;
        }
        ids.truncate(n);
        ids
    }
}

/// A graph's staged audio routes and its layout (oscairn_graph_routes).
#[derive(Default)]
pub struct Routes {
    routes: Vec<Route>,
    // A played change's routes taken out (end_routes): each channel at gain 0 until its frame, so the plan ramps it out.
    ending: Vec<(Route, u64)>,
    // The last Performance's routes from the graph input (leave_inputs), fading out through INPUT_OUT until their frame.
    leaving: Vec<(Route, u64)>,
    ramping: Vec<(u32, u64)>, // each node a played change's ramp reaches, until its frame: it forms no plugin group
    last: Vec<Route>,         // the routes the last plan was compiled from (committed)
    planned: Vec<Route>,      // planned's list: the routes and those ending
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    input_channels: u32,
    output_channels: u32,
}

type Result<T> = std::result::Result<T, i32>;

impl Routes {
    fn check_source(&self, f: &Facts, from: u32, audio: bool) -> Result<()> {
        if from == GRAPH_INPUT && (!audio || self.input_channels != 0) {
            return Ok(());
        }
        if !f.exists(from) {
            return Err(NO_SOURCE);
        }
        match audio {
            true if f.channels(from, true) == 0 => Err(SOURCE_NO_AUDIO),
            false if f.note_ports(from, true) == 0 => Err(SOURCE_NO_NOTES),
            _ => Ok(()),
        }
    }
    fn check_destination(&self, f: &Facts, to: u32, audio: bool) -> Result<()> {
        if to == GRAPH_OUTPUT && audio && self.output_channels != 0 {
            return Ok(());
        }
        if !f.exists(to) {
            return Err(NO_DESTINATION);
        }
        match audio {
            true if f.channels(to, false) == 0 => Err(DESTINATION_NO_AUDIO),
            false if f.note_ports(to, false) == 0 => Err(DESTINATION_NO_NOTES),
            _ => Ok(()),
        }
    }
    fn resolve(&self, f: &Facts, e: &Endpoint, source: bool, count: u32) -> Result<u32> {
        let node_ports;
        let ports = if source && e.node == GRAPH_INPUT {
            &self.inputs
        } else if !source && e.node == GRAPH_OUTPUT {
            &self.outputs
        } else {
            if !f.exists(e.node) {
                return Err(UNKNOWN_ENDPOINT);
            }
            node_ports = f.ports(e.node, source);
            if source && e.port == RING_OUT_PORT && f.rings_out(e.node) {
                if count == 0 || e.channel >= RING_OUT_CHANNELS || count > RING_OUT_CHANNELS - e.channel {
                    return Err(CHANNEL_RANGE);
                }
                return Ok(f.channels(e.node, true).wrapping_add(e.channel));
            }
            &node_ports
        };
        let mut offset = 0u32;
        for p in ports {
            if p.id == e.port {
                if count == 0 || e.channel >= p.channels || count > p.channels - e.channel {
                    return Err(CHANNEL_RANGE);
                }
                return Ok(offset.wrapping_add(e.channel));
            }
            offset = offset.wrapping_add(p.channels);
        }
        Err(UNKNOWN_PORT)
    }
    /// The whole batch or nothing: invalid ranges or limits cannot leave half of a mono-to-stereo connection.
    fn connect(&mut self, f: &Facts, connections: &[Route]) -> Result<()> {
        let mut next = self.routes.clone();
        for c in connections {
            self.resolve(f, &c.from, true, c.channels)?;
            self.resolve(f, &c.to, false, c.channels)?;
            if !c.gain.is_finite() || c.gain.abs() > 16.0 {
                return Err(GAIN);
            }
            for i in 0..c.channels {
                let mut channel = *c;
                channel.channels = 1;
                channel.from.channel = channel.from.channel.wrapping_add(i);
                channel.to.channel = channel.to.channel.wrapping_add(i);
                if let Some(existing) = next.iter_mut().find(|r| r.from == channel.from && r.to == channel.to && r.live == channel.live) {
                    existing.gain = c.gain;
                } else if next.len() == MAX_AUDIO_CONNECTIONS {
                    return Err(ROUTE_LIMIT);
                } else {
                    next.push(channel);
                }
            }
        }
        self.routes = next;
        Ok(())
    }
    fn main_channels(&self, f: &Facts, node: u32, input: bool) -> Vec<Endpoint> {
        let external = node == GRAPH_INPUT || node == GRAPH_OUTPUT;
        let ports = if external { (if input { &self.outputs } else { &self.inputs }).clone() } else { f.ports(node, !input) };
        let ids = if external { ports.first().map(|p| p.id).into_iter().collect() } else { f.main_ports(node, input) };
        let mut result = Vec::new();
        for id in ids {
            for p in ports.iter().filter(|p| p.id == id) {
                result.extend((0..p.channels).map(|channel| Endpoint { node, port: id, channel }));
            }
        }
        result
    }
    fn connect_nodes(&mut self, f: &Facts, from: u32, to: u32) -> Result<()> {
        self.check_source(f, from, true)?;
        self.check_destination(f, to, true)?;
        let (source, destination) = (self.main_channels(f, from, false), self.main_channels(f, to, true));
        let count = if source.len() == 1 && destination.len() == 2 { 2 } else { source.len().min(destination.len()) };
        let connections: Vec<Route> = (0..count)
            .filter_map(|i| {
                Some(Route { from: *source.get(i.min(source.len().checked_sub(1)?))?, to: *destination.get(i)?, channels: 1, gain: 1.0, live: [0; 4] })
            })
            .collect();
        self.connect(f, &connections)
    }
    fn disconnect(&mut self, f: &Facts, c: &Route, same_live: bool) -> Result<()> {
        self.resolve(f, &c.from, true, c.channels)?;
        self.resolve(f, &c.to, false, c.channels)?;
        self.routes.retain(|r| {
            !(r.from.node == c.from.node
                && r.to.node == c.to.node
                && (!same_live || r.live == c.live)
                && r.from.port == c.from.port
                && r.to.port == c.to.port
                && r.from.channel >= c.from.channel
                && r.from.channel - c.from.channel < c.channels
                && r.to.channel >= c.to.channel
                && r.to.channel - c.to.channel == r.from.channel - c.from.channel)
        });
        Ok(())
    }
    fn ring_out(&mut self, f: &Facts, current: &Routes, current_live: &[f32; 256], from: u32, node: u32) -> Result<u64> {
        if !f.exists(node) || !f.rings_out(node) {
            return Ok(0);
        }
        let Some(&main) = f.main_ports(node, false).first() else { return Ok(0) };
        let (mut routes, mut lost): (Vec<Route>, u64) = (Vec::new(), 0);
        for &r in &current.routes {
            let mut r = r;
            if r.from.node != from || r.from.port != main || r.from.channel >= 2 {
                continue;
            }
            freeze(&mut r, current_live);
            // No longer the outgoing chain (taken over): left out, the others ring; one that carries nothing is no loss.
            if r.to.node != GRAPH_OUTPUT && (!f.exists(r.to.node) || !f.retiring(r.to.node)) {
                if r.gain != 0.0 {
                    lost += 1;
                }
                continue;
            }
            r.from = Endpoint { node, port: RING_OUT_PORT, channel: r.from.channel };
            // Ways through different live gains, frozen, are one route: their gains summed.
            match routes.iter_mut().find(|x| x.from == r.from && x.to == r.to && x.channels == r.channels) {
                Some(same) => same.gain += r.gain,
                None => routes.push(r),
            }
        }
        for &r in &current.routes {
            // the earlier tail, fading out through its own chain
            if r.from.node == from && r.from.port == RING_OUT_PORT && r.from.channel < 2 && (r.to.node == GRAPH_OUTPUT || f.exists(r.to.node)) {
                routes.push(Route { from: Endpoint { node, port: RING_OUT_PORT, channel: r.from.channel + 2 }, ..r });
            }
        }
        self.connect(f, &routes)?;
        Ok(lost)
    }
    fn carry_over(&mut self, current: &Routes, current_live: &[f32; 256], ids: &BTreeSet<u32>) {
        // Live gains frozen at what they are now (the slots are the next Performance's); routes between the same channels
        // through different live gains become one, their gains summed.
        for &r in &current.routes {
            let mut r = r;
            if !(ids.contains(&r.from.node) && (ids.contains(&r.to.node) || r.to.node == GRAPH_OUTPUT)) {
                continue;
            }
            freeze(&mut r, current_live);
            match self.routes.iter_mut().find(|x| x.from == r.from && x.to == r.to && x.channels == r.channels && x.live == r.live) {
                Some(same) => same.gain += r.gain,
                None => self.routes.push(r),
            }
        }
    }
    fn fade_from(&mut self, nodes: &BTreeSet<u32>, slot: u8, live: &[f32; 256]) {
        for r in &mut self.routes {
            if nodes.contains(&r.from.node) && !nodes.contains(&r.to.node) && !r.live.contains(&slot) {
                let at = match r.live.iter().position(|&x| x == 0) {
                    Some(at) => at,
                    None => {
                        r.gain *= f64::from(live[usize::from(r.live[3])]);
                        3
                    }
                };
                r.live[at] = slot;
            }
        }
    }
}

/// A route's live gains folded into its gain, as a graph's are at this moment (Graph::liveGain), and named no more.
fn freeze(r: &mut Route, live: &[f32; 256]) {
    for slot in &mut r.live {
        r.gain *= f64::from(live[usize::from(*slot)]);
        *slot = 0;
    }
}

impl Zone {
    fn all_valid(zones: &[Zone]) -> bool {
        zones.len() <= ZONE_CAPACITY as usize && zones.iter().all(Zone::valid)
    }
}

fn code(result: Result<()>) -> i32 {
    result.err().unwrap_or(0)
}

/// # Safety
/// Every pointer argument below (and in edit_notes.rs): arrays of the counts given, live gains of 256, routes made by create.
pub(crate) unsafe fn slice<'a, T>(data: *const T, count: u32) -> &'a [T] {
    if count == 0 || data.is_null() {
        &[]
    } else {
        // SAFETY: the caller's contract.
        unsafe { std::slice::from_raw_parts(data, count as usize) }
    }
}

pub(crate) unsafe extern "C" fn create(inputs: *const Port, ni: u32, outputs: *const Port, no: u32) -> *mut Routes {
    // SAFETY: slice's contract.
    let (inputs, outputs) = unsafe { (slice(inputs, ni).to_vec(), slice(outputs, no).to_vec()) };
    let sum = |p: &[Port]| p.iter().fold(0u32, |a, p| a.wrapping_add(p.channels));
    let (input_channels, output_channels) = (sum(&inputs), sum(&outputs));
    Box::into_raw(Box::new(Routes { inputs, outputs, input_channels, output_channels, ..Default::default() }))
}
pub(crate) unsafe extern "C" fn destroy(routes: *mut Routes) {
    // SAFETY: made by create, used by nothing else now.
    drop(unsafe { Box::from_raw(routes) });
}
pub(crate) unsafe extern "C" fn get(routes: *const Routes, data: *mut *const Route) -> u32 {
    // SAFETY: slice's contract.
    unsafe {
        *data = (*routes).routes.as_ptr();
        (*routes).routes.len() as u32
    }
}
pub(crate) unsafe extern "C" fn connect(routes: *mut Routes, facts: *const Facts, data: *const Route, count: u32) -> i32 {
    // SAFETY: slice's contract.
    unsafe { code((*routes).connect(&*facts, slice(data, count))) }
}
pub(crate) unsafe extern "C" fn connect_nodes(routes: *mut Routes, facts: *const Facts, from: u32, to: u32) -> i32 {
    // SAFETY: slice's contract.
    unsafe { code((*routes).connect_nodes(&*facts, from, to)) }
}
pub(crate) unsafe extern "C" fn disconnect(routes: *mut Routes, facts: *const Facts, route: *const Route, same_live: bool) -> i32 {
    // SAFETY: slice's contract.
    unsafe { code((*routes).disconnect(&*facts, &*route, same_live)) }
}
pub(crate) unsafe extern "C" fn disconnect_nodes(routes: *mut Routes, from: u32, to: u32) {
    // SAFETY: slice's contract.
    unsafe { (*routes).routes.retain(|c| !(c.from.node == from && c.to.node == to)) };
}
pub(crate) unsafe extern "C" fn erase_node(routes: *mut Routes, node: u32) {
    // SAFETY: slice's contract.
    unsafe {
        let t = &mut *routes;
        let other = |e: &Route| e.from.node != node && e.to.node != node;
        t.routes.retain(other);
        t.ending.retain(|(e, _)| other(e));
        t.leaving.retain(|(e, _)| other(e));
        t.ramping.retain(|(n, _)| *n != node);
        t.last.retain(other);
    }
}
/// Whether `r` carries channel `e` (one channel wide): the same nodes and ports, the channel within its width.
fn carries(r: &Route, e: &Route) -> bool {
    r.from.node == e.from.node
        && r.from.port == e.from.port
        && r.to.node == e.to.node
        && r.to.port == e.to.port
        && e.from.channel >= r.from.channel
        && e.from.channel - r.from.channel < r.channels
        && e.to.channel >= r.to.channel
        && e.to.channel - r.to.channel == e.from.channel - r.from.channel
}
/// Before a commit at frame `now`: the ending routes past their frame or carried again go; for a played change
/// (`ramped`), each channel the last plan carried and the routes no longer do ends at `until`, and the nodes a route
/// new, changed or ending goes into ramp until then (`ramping`). Whether any is ending.
pub(crate) unsafe extern "C" fn end_routes(routes: *mut Routes, ramped: bool, now: u64, until: u64) -> bool {
    // SAFETY: slice's contract.
    let t = unsafe { &mut *routes };
    let staged = &t.routes;
    t.ending.retain(|(e, at)| *at > now && !staged.iter().any(|r| carries(r, e)));
    t.ramping.retain(|(_, at)| *at > now);
    t.leaving.retain(|(_, at)| *at > now);
    if ramped {
        for r in staged {
            let same = |l: &Route| l.from == r.from && l.to == r.to && l.channels == r.channels && l.gain == r.gain && l.live == r.live;
            if !t.last.iter().any(same) {
                t.ramping.push((r.to.node, until));
            }
        }
        for r in &t.last {
            for i in 0..r.channels {
                let mut e = *r;
                e.from.channel += i;
                e.to.channel += i;
                e.channels = 1;
                e.gain = 0.0;
                if !staged.iter().any(|s| carries(s, &e)) && !t.ending.iter().any(|(x, _)| carries(x, &e) && x.live == e.live) {
                    t.ending.push((e, until));
                    t.ramping.push((e.to.node, until));
                }
            }
        }
    }
    !t.ending.is_empty()
}
/// What a plan is compiled from: the routes, those from the graph input through INPUT_IN as well, then those ending at gain 0 and
/// the last Performance's leaving (valid until the next change).
pub(crate) unsafe extern "C" fn planned(routes: *mut Routes, data: *mut *const Route) -> u32 {
    // SAFETY: slice's contract.
    unsafe {
        let t = &mut *routes;
        t.planned.clear();
        t.planned.extend_from_slice(&t.routes);
        // shortcut: a route through four live gains already has no room for the fade and starts whole; widen Route::live if it is heard.
        for r in t.planned.iter_mut().filter(|r| r.from.node == GRAPH_INPUT) {
            if let Some(slot) = r.live.iter_mut().find(|s| **s == 0) {
                *slot = INPUT_IN;
            }
        }
        t.planned.extend(t.ending.iter().chain(&t.leaving).map(|(e, _)| *e));
        *data = t.planned.as_ptr();
        t.planned.len() as u32
    }
}
/// Whether a played change's ramp reaches `node` (end_routes): the engine mixes into it, not a plugin group.
pub(crate) unsafe extern "C" fn ramping(routes: *const Routes, node: u32) -> bool {
    // SAFETY: slice's contract.
    unsafe { (*routes).ramping.iter().any(|(n, _)| *n == node) }
}
/// A plan compiled from the routes: the next played change ends what they carry and its routes do not.
pub(crate) unsafe extern "C" fn committed(routes: *mut Routes) {
    // SAFETY: slice's contract.
    unsafe { (*routes).last = (*routes).routes.clone() };
}
pub(crate) unsafe extern "C" fn share(routes: *mut Routes, facts: *const Facts, id: u32) {
    // SAFETY: slice's contract.
    unsafe {
        let ports = (*facts).ports(id, true);
        (*routes).routes.retain(|r| !((r.from.node == id && !ports.iter().any(|p| p.id == r.from.port)) || r.to.node == id));
    }
}
pub(crate) unsafe extern "C" fn ring_out(
    routes: *mut Routes,
    facts: *const Facts,
    current: *const Routes,
    current_live: *const f32,
    from: u32,
    node: u32,
    lost: *mut u64,
) -> i32 {
    // SAFETY: slice's contract.
    unsafe {
        *lost = 0;
        match (*routes).ring_out(&*facts, &*current, &*current_live.cast::<[f32; 256]>(), from, node) {
            Ok(n) => {
                *lost = n;
                0
            }
            Err(e) => e,
        }
    }
}
pub(crate) unsafe extern "C" fn carry_over(routes: *mut Routes, current: *const Routes, current_live: *const f32, ids: *const u32, count: u32) {
    // SAFETY: slice's contract.
    unsafe {
        let ids: BTreeSet<u32> = slice(ids, count).iter().copied().collect();
        (*routes).carry_over(&*current, &*current_live.cast::<[f32; 256]>(), &ids);
    }
}
/// `current`'s routes from the graph input, which the next Performance's `routes` do not begin with: they fade out until `until`,
/// each into the node `to` gives for its destination (a plugin kept may have another ID here; none: the route is cut).
///
/// # Safety
/// Two live tables.
pub(crate) unsafe fn leave_inputs(routes: *mut Routes, current: *const Routes, live: &[f32; 256], until: u64, to: impl Fn(u32) -> Option<u32>) -> bool {
    // SAFETY: the caller's contract.
    let (t, current) = unsafe { (&mut *routes, &*current) };
    if t.inputs != current.inputs {
        return false; // another device's channels
    }
    t.leaving.clear();
    for &r in current.routes.iter().filter(|r| r.from.node == GRAPH_INPUT) {
        let Some(node) = (if r.to.node == GRAPH_OUTPUT { Some(GRAPH_OUTPUT) } else { to(r.to.node) }) else { continue };
        let mut r = r;
        freeze(&mut r, live);
        r.to.node = node;
        r.live[0] = INPUT_OUT;
        t.leaving.push((r, until));
    }
    !t.leaving.is_empty()
}
pub(crate) unsafe extern "C" fn fade_routes(routes: *mut Routes, nodes: *const u32, nn: u32, ringing: *const u32, nr: u32, slot: u8) {
    // SAFETY: slice's contract.
    unsafe {
        let (nodes, ringing) = (slice(nodes, nn), slice(ringing, nr));
        for r in &mut (*routes).routes {
            if r.to.node == GRAPH_OUTPUT && (if r.from.port == RING_OUT_PORT { ringing.contains(&r.from.node) } else { nodes.contains(&r.from.node) }) {
                r.live[0] = slot;
            }
        }
    }
}
pub(crate) unsafe extern "C" fn fade_from(routes: *mut Routes, nodes: *const u32, count: u32, slot: u8, live: *const f32) {
    // SAFETY: slice's contract.
    unsafe {
        let nodes: BTreeSet<u32> = slice(nodes, count).iter().copied().collect();
        (*routes).fade_from(&nodes, slot, &*live.cast::<[f32; 256]>());
    }
}
pub(crate) unsafe extern "C" fn unfade(routes: *mut Routes, slot: u8) {
    // SAFETY: slice's contract.
    for x in unsafe { (*routes).routes.iter_mut() }.flat_map(|r| r.live.iter_mut()) {
        if *x == slot {
            *x = 0;
        }
    }
}
pub(crate) unsafe extern "C" fn add_input_port(routes: *mut Routes, port: Port) -> i32 {
    // SAFETY: slice's contract.
    let r = unsafe { &mut *routes };
    if port.channels == 0 || r.inputs.iter().any(|p| p.id == port.id) {
        return UNKNOWN_PORT;
    }
    let Some(total) = r.input_channels.checked_add(port.channels).filter(|&n| n <= 256) else {
        return CHANNEL_RANGE;
    };
    r.inputs.push(port);
    r.input_channels = total;
    0
}
pub(crate) unsafe extern "C" fn remove_input_port(routes: *mut Routes, id: u32) {
    // SAFETY: slice's contract.
    let r = unsafe { &mut *routes };
    let gone = |route: &Route| route.from.node == GRAPH_INPUT && route.from.port == id;
    r.routes.retain(|route| !gone(route));
    r.ending.retain(|(route, _)| !gone(route));
    r.leaving.retain(|(route, _)| !gone(route));
    r.last.retain(|route| !gone(route));
    r.planned.retain(|route| !gone(route));
    r.inputs.retain(|p| p.id != id);
    r.input_channels = r.inputs.iter().fold(0u32, |n, p| n.saturating_add(p.channels));
}
pub(crate) unsafe extern "C" fn reorder_input_ports(routes: *mut Routes, ports: *const Port, count: u32) {
    // SAFETY: slice's contract.
    let r = unsafe { &mut *routes };
    let desired = if count == 0 || ports.is_null() {
        &[]
    } else {
        // SAFETY: caller passes a valid `ports` array of length `count` for the duration of this call.
        unsafe { std::slice::from_raw_parts(ports, count as usize) }
    };
    r.inputs.clear();
    r.inputs.extend_from_slice(desired);
    r.input_channels = r.inputs.iter().fold(0u32, |n, p| n.saturating_add(p.channels));
}
pub(crate) unsafe extern "C" fn drop_ring_out(routes: *mut Routes, node: u32, older: bool) {
    // SAFETY: slice's contract.
    unsafe { (*routes).routes.retain(|r| !(r.from.node == node && r.from.port == RING_OUT_PORT && (!older || r.from.channel >= 2))) };
}
pub(crate) unsafe extern "C" fn ring_out_routes(routes: *const Routes, node: u32) -> u64 {
    // SAFETY: slice's contract.
    unsafe { (*routes).routes.iter().filter(|r| r.from.node == node && r.from.port == RING_OUT_PORT).count() as u64 }
}
fn no_routes() -> Routes {
    Routes::default()
}
pub(crate) unsafe extern "C" fn check_notes(facts: *const Facts, from: u32, to: u32, zones: *const Zone, count: u32) -> i32 {
    // SAFETY: slice's contract.
    let (f, zones) = unsafe { (&*facts, slice(zones, count)) };
    let none = no_routes();
    code(none.check_source(f, from, false).and_then(|()| none.check_destination(f, to, false)).and_then(|()| {
        if Zone::all_valid(zones) {
            Ok(())
        } else {
            Err(ZONES)
        }
    }))
}
pub(crate) unsafe extern "C" fn check_tap(facts: *const Facts, from: u32, zones: *const Zone, count: u32, channel: u8) -> i32 {
    // SAFETY: slice's contract.
    let (f, zones) = unsafe { (&*facts, slice(zones, count)) };
    let none = no_routes();
    code(none.check_source(f, from, false).and_then(|()| match () {
        () if !Zone::all_valid(zones) => Err(ZONES),
        () if channel > 16 => Err(MIDI_CHANNEL),
        () => Ok(()),
    }))
}
pub(crate) unsafe extern "C" fn check_harmony(zones: *const Zone, count: u32, root: u8, scale: u16) -> i32 {
    // SAFETY: slice's contract.
    let zones = unsafe { slice(zones, count) };
    if !Zone::all_valid(zones) || root > 11 || scale >= 4096 || scale & 1 == 0 {
        HARMONY
    } else {
        0
    }
}
pub(crate) unsafe extern "C" fn keep_taps(old: *const Tap, no: u32, next: *const Tap, nn: u32, kept: *mut i32) {
    // SAFETY: slice's contract.
    let (old, next, kept) = unsafe { (slice(old, no), slice(next, nn), std::slice::from_raw_parts_mut(kept, nn as usize)) };
    // A tap whose chosen destination changed is a different tap: its held notes get their offs with the old settings.
    for (i, t) in next.iter().enumerate() {
        let k = old.iter().position(|o| o.key == t.key && o.from == t.from && o.destination == t.destination).map(|k| k as i32);
        kept[i] = match k {
            Some(k) if !kept[..i].contains(&k) => k,
            _ => -1,
        };
    }
}
pub(crate) unsafe extern "C" fn keep_harmonies(old: *const Harmony, no: u32, next: *const Harmony, nn: u32, kept: *mut i32) {
    // SAFETY: slice's contract, the zones included.
    let (old, next, kept) = unsafe { (slice(old, no), slice(next, nn), std::slice::from_raw_parts_mut(kept, nn as usize)) };
    // SAFETY: as above.
    let zones = |h: &Harmony| unsafe { slice(h.zones, h.zone_count) };
    for (i, h) in next.iter().enumerate() {
        // Held keys came through the old input and zones: if either changed, later releases may never reach them.
        kept[i] = match old.iter().position(|o| o.key == h.key) {
            Some(k) if old[k].input == h.input && zones(&old[k]) == zones(h) => k as i32,
            _ => -1,
        };
    }
}

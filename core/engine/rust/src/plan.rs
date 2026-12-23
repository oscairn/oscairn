// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's plan compiler (Graph::compile) in Rust, over the plain data of
//! core/engine/src/graph_plan.h: an Input (the staged topology, what the plugins say of themselves)
//! read from its bytes, an Output written to them. engine-graph-diff replays against it, byte
//! for byte, the plans of the C++ it replaced (graph_cpp.cpp, recorded before its deletion). Control thread; nothing here panics on
//! any input: what cannot be read or planned is an error.

use std::collections::BTreeMap;

const GRAPH_INPUT: u32 = 0xFFFF_FFFE;
const GRAPH_OUTPUT: u32 = 0xFFFF_FFFF;
const RING_OUT_PORT: u32 = 0xFFFF_FFFE;
const RING_OUT_CHANNELS: u32 = 4;
const MAX_GROUP_ROUTES: u32 = 64; // PluginHost::maxGroupRoutes
const BAD_CHANNELS: u32 = 0xFFFF_FFFF;

#[derive(Default, Clone, Copy)]
pub(crate) struct Port {
    pub(crate) id: u32,
    pub(crate) channels: u32,
}
#[derive(Default)]
pub(crate) struct Param {
    pub(crate) id: u32,
    pub(crate) minimum: f64,
    pub(crate) maximum: f64,
    pub(crate) stepped: bool,
    pub(crate) readonly: bool,
}
#[derive(Default)]
pub(crate) struct Node {
    pub(crate) id: u32,
    pub(crate) host: u32,
    pub(crate) group: u32,
    pub(crate) retiring: bool,
    pub(crate) audio_inputs: u32,
    pub(crate) audio_outputs: u32,
    pub(crate) inputs: Vec<Port>,
    pub(crate) outputs: Vec<Port>,
    pub(crate) rings_out: bool,
    pub(crate) context: bool,
    pub(crate) engine: u32,
    pub(crate) bus: u32,
    pub(crate) channel: u16,
    pub(crate) engine_inputs: u32,
    pub(crate) engine_outputs: u32,
    pub(crate) engine_buses: Vec<u32>,
    pub(crate) lane: u32,
    pub(crate) groupable: bool,
    pub(crate) late: bool,
    pub(crate) params: Vec<Param>,
}
#[derive(Default, Clone, Copy)]
pub(crate) struct Endpoint {
    pub(crate) node: u32,
    pub(crate) port: u32,
    pub(crate) channel: u32,
}
#[derive(Default)]
pub(crate) struct Route {
    pub(crate) from: Endpoint,
    pub(crate) to: Endpoint,
    pub(crate) channels: u32,
    pub(crate) gain: f64,
    pub(crate) live: [u8; 4],
}
#[derive(Default)]
pub(crate) struct NoteEdge {
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) route: u32,
    pub(crate) zones: u32,
    pub(crate) part: u32,
    pub(crate) draining: bool,
}
#[derive(Default)]
pub(crate) struct Mapping {
    pub(crate) source: u32,
    pub(crate) lane: u32,
    pub(crate) target: u32,
    pub(crate) param: u32,
}
#[derive(Default)]
pub(crate) struct ControlTarget {
    pub(crate) target: u32,
    pub(crate) param: u32,
}
#[derive(Default)]
pub(crate) struct ControlLane {
    pub(crate) source: u32,
    pub(crate) lane: u32,
    pub(crate) targets: Vec<ControlTarget>,
}
#[derive(Default)]
pub(crate) struct Input {
    pub(crate) ramped: bool,
    pub(crate) worker_groups: bool,
    pub(crate) worker_rest: u8,
    pub(crate) max_frames: u32,
    pub(crate) layout_inputs: Vec<Port>,
    pub(crate) layout_outputs: Vec<Port>,
    pub(crate) nodes: Vec<Node>,
    pub(crate) routes: Vec<Route>,
    pub(crate) notes: Vec<NoteEdge>,
    pub(crate) mappings: Vec<Mapping>,
    pub(crate) controls: Vec<ControlLane>,
    pub(crate) taps: Vec<u32>,
    pub(crate) harmonies: Vec<Vec<u32>>,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct AudioRoute {
    pub(crate) source: i32,
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) gain: f32,
    pub(crate) live: [u8; 4],
}
pub(crate) struct Context {
    pub(crate) node: u32,
    pub(crate) channel: i16,
    pub(crate) offset: u32,
    pub(crate) channels: u32,
}
pub(crate) struct NoteSource {
    pub(crate) step: i32,
    pub(crate) edge: u32,
    pub(crate) draining: bool,
    pub(crate) peers: Vec<u32>,
    pub(crate) channel: i16,
}
pub(crate) struct LaneRoute {
    pub(crate) lane: u32,
    pub(crate) target: i32,
    pub(crate) param: u32,
    pub(crate) minimum: f64,
    pub(crate) maximum: f64,
    pub(crate) stepped: bool,
    pub(crate) notes: i16,
    pub(crate) channel: i16,
    pub(crate) control: i32,
}
pub(crate) struct Fused {
    pub(crate) source: i32,
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) gain: f32,
    pub(crate) live: [u8; 4],
    pub(crate) first: bool,
}
pub(crate) struct Link {
    pub(crate) step: u32,
    pub(crate) gain: f32,
}
#[derive(Default)]
pub(crate) struct Step {
    pub(crate) node: u32,
    pub(crate) shared: bool,
    pub(crate) audio_inputs: u32,
    pub(crate) audio_outputs: u32,
    pub(crate) ring_out: bool,
    pub(crate) contexts: Vec<Context>,
    pub(crate) notes: Vec<NoteSource>,
    pub(crate) harmony: i32,
    pub(crate) routes: Vec<LaneRoute>,
    pub(crate) lanes_in: bool,
    pub(crate) lane: u32,
    pub(crate) in_process: bool,
    pub(crate) late: bool,
    pub(crate) may_rest: bool,
    pub(crate) fused: Vec<Fused>,
    pub(crate) sources: Vec<AudioRoute>,
    pub(crate) next: Vec<Link>,
}
#[derive(Default)]
pub(crate) struct Output {
    pub(crate) costs: Vec<u32>,
    pub(crate) steps: Vec<Step>,
    pub(crate) waves: Vec<u32>,
    pub(crate) grouped: Vec<u32>,
    pub(crate) outputs: Vec<AudioRoute>,
    pub(crate) taps: Vec<(u32, i32)>,
    pub(crate) controls: Vec<(u32, u32)>,
    pub(crate) lanes: u32,
}

/// What Graph::compile throws: a cycle (std::runtime_error), an invalid route (std::invalid_argument), or
/// a node, port or step the plan names and does not have (std::out_of_range; the graph never stages one).
#[derive(Debug, PartialEq)]
pub(crate) enum Fail {
    Cycle,
    Invalid(&'static str),
    Range,
}
impl Fail {
    /// What the C++ threw with it.
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Fail::Cycle => "the graph's connections form a cycle",
            Fail::Invalid(m) => m,
            Fail::Range => "graph plan: no such node, port or step",
        }
    }
}

struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn bool(&mut self) -> Option<bool> {
        self.u8().map(|b| b != 0)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn f64(&mut self) -> Option<f64> {
        self.take().map(f64::from_le_bytes)
    }
    fn live(&mut self) -> Option<[u8; 4]> {
        self.take()
    }
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return None; // every item is a byte or more
        }
        (0..n).map(|_| item(self)).collect()
    }
    fn port(&mut self) -> Option<Port> {
        Some(Port { id: self.u32()?, channels: self.u32()? })
    }
    fn endpoint(&mut self) -> Option<Endpoint> {
        Some(Endpoint { node: self.u32()?, port: self.u32()?, channel: self.u32()? })
    }
    fn node(&mut self) -> Option<Node> {
        Some(Node {
            id: self.u32()?,
            host: self.u32()?,
            group: self.u32()?,
            retiring: self.bool()?,
            audio_inputs: self.u32()?,
            audio_outputs: self.u32()?,
            inputs: self.list(Self::port)?,
            outputs: self.list(Self::port)?,
            rings_out: self.bool()?,
            context: self.bool()?,
            engine: self.u32()?,
            bus: self.u32()?,
            channel: self.u16()?,
            engine_inputs: self.u32()?,
            engine_outputs: self.u32()?,
            engine_buses: self.list(Self::u32)?,
            lane: self.u32()?,
            groupable: self.bool()?,
            late: self.bool()?,
            params: self.list(|r| Some(Param { id: r.u32()?, minimum: r.f64()?, maximum: r.f64()?, stepped: r.bool()?, readonly: r.bool()? }))?,
        })
    }
    fn input(&mut self) -> Option<Input> {
        Some(Input {
            ramped: self.bool()?,
            worker_groups: self.bool()?,
            worker_rest: self.u8()?,
            max_frames: self.u32()?,
            layout_inputs: {
                self.u32()?; // the input and output channels, which the C++ compile checks elsewhere
                self.u32()?;
                self.list(Self::port)?
            },
            layout_outputs: self.list(Self::port)?,
            nodes: self.list(Self::node)?,
            routes: self.list(|r| Some(Route { from: r.endpoint()?, to: r.endpoint()?, channels: r.u32()?, gain: r.f64()?, live: r.live()? }))?,
            notes: self.list(|r| Some(NoteEdge { from: r.u32()?, to: r.u32()?, route: r.u32()?, zones: r.u32()?, part: r.u32()?, draining: r.bool()? }))?,
            mappings: self.list(|r| Some(Mapping { source: r.u32()?, lane: r.u32()?, target: r.u32()?, param: r.u32()? }))?,
            controls: self.list(|r| {
                Some(ControlLane { source: r.u32()?, lane: r.u32()?, targets: r.list(|r| Some(ControlTarget { target: r.u32()?, param: r.u32()? }))? })
            })?,
            taps: self.list(Self::u32)?,
            harmonies: self.list(|r| r.list(Self::u32))?,
        })
    }
}

#[derive(Default)]
struct Writer(Vec<u8>);
impl Writer {
    fn put(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    fn u32(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.put(&v.to_le_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.put(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.put(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.put(&v.to_le_bytes());
    }
    fn bool(&mut self, v: bool) {
        self.put(&[u8::from(v)]);
    }
    fn count(&mut self, n: usize) {
        self.u32(n as u32);
    }
    fn list<T>(&mut self, items: &[T], mut item: impl FnMut(&mut Self, &T)) {
        self.count(items.len());
        for x in items {
            item(self, x);
        }
    }
    fn route(&mut self, r: &AudioRoute) {
        self.i32(r.source);
        self.u32(r.from);
        self.u32(r.to);
        self.f32(r.gain);
        self.put(&r.live);
    }
    fn step(&mut self, s: &Step) {
        self.u32(s.node);
        self.bool(s.shared);
        self.u32(s.audio_inputs);
        self.u32(s.audio_outputs);
        self.bool(s.ring_out);
        self.list(&s.contexts, |w, c| {
            w.u32(c.node);
            w.i16(c.channel);
            w.u32(c.offset);
            w.u32(c.channels);
        });
        self.list(&s.notes, |w, n| {
            w.i32(n.step);
            w.u32(n.edge);
            w.bool(n.draining);
            w.list(&n.peers, |w, p| w.u32(*p));
            w.i16(n.channel);
        });
        self.i32(s.harmony);
        self.list(&s.routes, |w, r| {
            w.u32(r.lane);
            w.i32(r.target);
            w.u32(r.param);
            w.f64(r.minimum);
            w.f64(r.maximum);
            w.bool(r.stepped);
            w.i16(r.notes);
            w.i16(r.channel);
            w.i32(r.control);
        });
        self.bool(s.lanes_in);
        self.u32(s.lane);
        self.bool(s.in_process);
        self.bool(s.late);
        self.bool(s.may_rest);
        self.list(&s.fused, |w, f| {
            w.i32(f.source);
            w.u32(f.from);
            w.u32(f.to);
            w.f32(f.gain);
            w.put(&f.live);
            w.bool(f.first);
        });
        self.list(&s.sources, Self::route);
        self.list(&s.next, |w, l| {
            w.u32(l.step);
            w.f32(l.gain);
        });
    }
    /// graph_plan.h's Output: a plan, or its error with the costs made before it.
    fn output(&mut self, out: &Output, fail: Option<&Fail>) {
        let (error, message): (u8, &str) = match fail {
            None => (0, ""),
            Some(Fail::Cycle) => (1, Fail::Cycle.message()),
            Some(Fail::Invalid(m)) => (2, m),
            Some(Fail::Range) => (3, Fail::Range.message()),
        };
        self.put(&[error]);
        self.count(message.len());
        self.put(message.as_bytes());
        self.list(if error == 1 { &[] } else { &out.costs[..] }, |w, c| w.u32(*c));
        let planned = fail.is_none();
        let none = Output::default();
        let out = if planned { out } else { &none };
        self.list(&out.steps, Self::step);
        self.list(&out.waves, |w, x| w.u32(*x));
        self.list(&out.grouped, |w, x| w.u32(*x));
        self.list(&out.outputs, Self::route);
        self.list(&out.taps, |w, t| {
            w.u32(t.0);
            w.i32(t.1);
        });
        self.list(&out.controls, |w, c| {
            w.u32(c.0);
            w.u32(c.1);
        });
        self.u32(out.lanes);
    }
}

type Edge = (u32, u32);

pub(crate) fn plan(input: &Input, out: &mut Output) -> Result<(), Fail> {
    let nodes: BTreeMap<u32, &Node> = input.nodes.iter().map(|n| (n.id, n)).collect();
    let has = |id: u32| nodes.contains_key(&id);
    let at = |id: u32| nodes.get(&id).copied().ok_or(Fail::Range);
    // RFC 0021 slice 3: the nodes playing sounds of one shared engine are one step, its first node's
    // (the lead); every edge to or from any of them is the lead's.
    let mut leads: BTreeMap<u32, u32> = BTreeMap::new();
    let mut lead: BTreeMap<u32, u32> = BTreeMap::new();
    for n in input.nodes.iter().filter(|n| n.context) {
        lead.insert(n.id, *leads.entry(n.engine).or_insert(n.id));
    }
    let lead_of = |id: u32| lead.get(&id).copied().unwrap_or(id);
    // Dependency order (Kahn's algorithm), lowest node ID first among ready nodes so the order is stable.
    let mut indegree: BTreeMap<u32, i32> = input.nodes.iter().filter(|n| lead_of(n.id) == n.id).map(|n| (n.id, 0)).collect();
    let internal = |e: Edge| has(e.0) && has(e.1);
    let led = |from: u32, to: u32| (if has(from) { lead_of(from) } else { from }, if has(to) { lead_of(to) } else { to });
    let note_dependencies: Vec<Edge> = input.notes.iter().map(|e| led(e.from, e.to)).collect();
    let audio_dependencies: Vec<Edge> = input.routes.iter().map(|e| led(e.from.node, e.to.node)).collect();
    let mut mapping_edges: Vec<Edge> = input.mappings.iter().map(|m| led(m.source, m.target)).collect();
    for c in &input.controls {
        mapping_edges.extend(c.targets.iter().map(|t| led(c.source, t.target)));
    }
    let all = [&audio_dependencies, &note_dependencies, &mapping_edges];
    for &e in all.iter().flat_map(|edges| edges.iter()) {
        if internal(e) {
            *indegree.entry(e.1).or_insert(0) += 1;
        }
    }
    let mut order: Vec<u32> = Vec::new();
    while order.len() < indegree.len() {
        let id = *indegree.iter().find(|d| *d.1 == 0).ok_or(Fail::Cycle)?.0;
        indegree.insert(id, -1); // done
        order.push(id);
        for &e in all.iter().flat_map(|edges| edges.iter()) {
            if e.0 == id && internal(e) {
                *indegree.entry(e.1).or_insert(0) -= 1;
            }
        }
    }
    // RFC 0034: waves; RFC 0045's plugin groups (see Graph::compile).
    let grouping = !input.ramped && input.max_frames <= 8192 && input.worker_groups;
    let groupable = |id: u32| -> Result<bool, Fail> {
        let n = at(id)?;
        Ok(n.groupable
            && n.lane != 0
            && !n.retiring
            && !input.routes.iter().any(|r| (lead_of(r.from.node) == id && r.from.port == RING_OUT_PORT) || (r.to.node == id && r.to.port == RING_OUT_PORT)))
    };
    let mut floors: BTreeMap<u32, u32> = BTreeMap::new();
    let waves = |floors: &BTreeMap<u32, u32>, wave: &mut BTreeMap<u32, u32>, group_of: &mut BTreeMap<u32, u32>| -> Result<(), Fail> {
        wave.clear();
        group_of.clear();
        for (i, &id) in order.iter().enumerate() {
            let wave_at = |wave: &BTreeMap<u32, u32>, x: u32| wave.get(&x).copied().ok_or(Fail::Range);
            let mut w = floors.get(&id).copied().unwrap_or(0);
            for &e in all.iter().flat_map(|edges| edges.iter()) {
                if e.1 == id && internal(e) {
                    w = w.max(wave_at(wave, e.0)? + 1);
                }
            }
            let mut apart = 0; // one past the waves of earlier nodes sharing its engine
            let node = at(id)?;
            for &other in &order[..i] {
                let o = at(other)?;
                if o.group == node.group || o.host == node.host {
                    apart = apart.max(wave_at(wave, other)? + 1);
                }
            }
            w = w.max(apart);
            if grouping && groupable(id)? {
                group_of.insert(id, id);
                let mut group: Option<u32> = None;
                let mut joins = true;
                for &e in audio_dependencies.iter().filter(|e| e.1 == id) {
                    let g = group_of.get(&e.0).copied();
                    let differs = |g: u32| group.is_some_and(|x| x != g);
                    match g {
                        Some(g) if internal(e) && !differs(g) && at(e.0)?.lane == node.lane => group = Some(g),
                        _ => {
                            joins = false;
                            break;
                        }
                    }
                }
                let routes: u32 = input.routes.iter().filter(|r| r.to.node == id).map(|r| r.channels).fold(0u32, u32::wrapping_add);
                if let (true, Some(group), true) = (joins, group, routes <= MAX_GROUP_ROUTES) {
                    let w0 = wave_at(wave, group)?;
                    for &e in [&note_dependencies, &mapping_edges].iter().flat_map(|edges| edges.iter()) {
                        if e.1 == id && internal(e) && wave_at(wave, e.0)? >= w0 {
                            joins = false;
                        }
                    }
                    if joins && apart <= w0 {
                        w = w0;
                        group_of.insert(id, group);
                    }
                }
            }
            wave.insert(id, w);
        }
        Ok(())
    };
    let (mut wave, mut group_of) = (BTreeMap::new(), BTreeMap::new());
    waves(&floors, &mut wave, &mut group_of)?;
    let mut riders: Vec<(u32, u32)> = Vec::new(); // a node fed by nothing, and a node of its process's group whose wave it rides
    let fed = |id: u32| all.iter().any(|edges| edges.iter().any(|e| e.1 == id));
    let wave_at = |wave: &BTreeMap<u32, u32>, x: u32| wave.get(&x).copied().ok_or(Fail::Range);
    if grouping {
        for &id in &order {
            if !groupable(id)? || fed(id) {
                continue;
            }
            let mut anchor: Option<u32> = None;
            let mut alone = true;
            for &x in &order {
                if x == id || !groupable(x)? || !fed(x) || at(x)?.lane != at(id)?.lane {
                    continue;
                }
                let (wx, wi) = (wave_at(&wave, x)?, wave_at(&wave, id)?);
                if wx == wi {
                    alone = false;
                }
                if wx > wi && anchor.map_or(Ok(true), |a| wave_at(&wave, a).map(|wa| wx < wa))? {
                    anchor = Some(x);
                }
            }
            if let (true, Some(anchor)) = (alone, anchor) {
                floors.insert(id, wave_at(&wave, anchor)?);
                riders.push((id, anchor));
            }
        }
    }
    if !floors.is_empty() {
        waves(&floors, &mut wave, &mut group_of)?;
    }
    for &id in &order {
        wave_at(&wave, id)?;
    }
    order.sort_by_key(|id| wave.get(id).copied().unwrap_or(0)); // stable, as std::stable_sort

    let mut step_of: BTreeMap<u32, i32> = BTreeMap::new();
    let mut context_of: BTreeMap<u32, (i16, u32)> = BTreeMap::new(); // a context's channel and its bus's first channel
    let mut late: Vec<bool> = Vec::new(); // each step's host renders a block late
    let steps = &mut out.steps;
    for &id in &order {
        let node = at(id)?;
        let mut step = Step { node: id, audio_inputs: node.audio_inputs, audio_outputs: node.audio_outputs, harmony: -1, ..Step::default() };
        if node.context {
            step.shared = true;
            out.costs.push(node.engine);
            if node.engine_inputs == BAD_CHANNELS || node.engine_outputs == BAD_CHANNELS {
                return Err(Fail::Invalid("Invalid audio ports: zero/too many channels or duplicate port ID"));
            }
            step.audio_inputs = node.engine_inputs;
            step.audio_outputs = node.engine_outputs;
            for (&other, &l) in &lead {
                if l != id {
                    continue;
                }
                let n = at(other)?;
                let buses = node.engine_buses.get(..n.bus as usize).ok_or(Fail::Range)?;
                let offset = buses.iter().fold(0u32, |a, &c| a.wrapping_add(c));
                let channels = *node.engine_buses.get(n.bus as usize).ok_or(Fail::Range)?;
                step.contexts.push(Context { node: other, channel: n.channel as i16, offset, channels });
                context_of.insert(other, (n.channel as i16, offset));
                step_of.insert(other, steps.len() as i32);
            }
        }
        // The ring-out buffer's four channels, after the node's own, while it is routed.
        step.ring_out = input.routes.iter().any(|r| r.from.node == id && r.from.port == RING_OUT_PORT);
        if step.ring_out {
            step.audio_outputs = step.audio_outputs.wrapping_add(RING_OUT_CHANNELS);
        }
        step_of.insert(id, steps.len() as i32);
        if let Some(last) = steps.last() {
            if wave_at(&wave, id)? != wave_at(&wave, last.node)? {
                out.waves.push(steps.len() as u32);
            }
        }
        late.push(node.late);
        steps.push(step);
    }
    if !steps.is_empty() {
        out.waves.push(steps.len() as u32);
    }
    let step_at = |step_of: &BTreeMap<u32, i32>, id: u32| step_of.get(&id).copied().ok_or(Fail::Range);
    let resolve = |e: &Endpoint, source: bool, count: u32| -> Result<u32, Fail> {
        let ports = if source && e.node == GRAPH_INPUT {
            &input.layout_inputs
        } else if !source && e.node == GRAPH_OUTPUT {
            &input.layout_outputs
        } else {
            let n = nodes.get(&e.node).ok_or(Fail::Invalid("Unknown audio endpoint node"))?;
            if source && e.port == RING_OUT_PORT && n.rings_out {
                if count == 0 || e.channel >= RING_OUT_CHANNELS || count > RING_OUT_CHANNELS - e.channel {
                    return Err(Fail::Invalid("Audio channel range exceeds selected port"));
                }
                return Ok(n.audio_outputs.wrapping_add(e.channel));
            }
            if source {
                &n.outputs
            } else {
                &n.inputs
            }
        };
        let mut offset = 0u32;
        for p in ports {
            if p.id == e.port {
                if count == 0 || e.channel >= p.channels || count > p.channels - e.channel {
                    return Err(Fail::Invalid("Audio channel range exceeds selected port"));
                }
                return Ok(offset.wrapping_add(e.channel));
            }
            offset = offset.wrapping_add(p.channels);
        }
        Err(Fail::Invalid("Unknown audio port ID"))
    };
    for c in &input.routes {
        let (from, to) = (resolve(&c.from, true, c.channels)?, resolve(&c.to, false, c.channels)?);
        for i in 0..c.channels {
            let mut source = from.wrapping_add(i);
            if let Some(&(_, offset)) = context_of.get(&c.from.node) {
                source = source.wrapping_add(offset); // its bus on the instance
            }
            let r = AudioRoute {
                source: if c.from.node == GRAPH_INPUT { -1 } else { step_at(&step_of, c.from.node)? },
                from: source,
                to: to.wrapping_add(i),
                gain: c.gain as f32,
                live: c.live,
            };
            if c.to.node == GRAPH_OUTPUT {
                out.outputs.push(r);
            } else {
                let s = step_at(&step_of, c.to.node)? as usize;
                steps.get_mut(s).ok_or(Fail::Range)?.sources.push(r);
            }
        }
    }
    for step in steps.iter_mut() {
        if group_of.get(&step.node).is_some_and(|&g| g != step.node) {
            let mut written = vec![false; step.audio_inputs as usize];
            for r in &step.sources {
                let slot = written.get_mut(r.to as usize);
                let first = slot.as_deref() == Some(&false);
                if let Some(w) = slot {
                    *w = true;
                }
                step.fused.push(Fused { source: r.source, from: r.from, to: r.to, gain: r.gain, live: r.live, first });
            }
            out.grouped.push(step.node);
        }
    }
    for &(id, anchor) in &riders {
        if wave_at(&wave, id)? == wave_at(&wave, anchor)? {
            out.grouped.push(id);
        }
    }
    for (k, e) in input.notes.iter().enumerate() {
        if !has(e.to) || (e.from != GRAPH_INPUT && !has(e.from)) {
            continue;
        }
        let channel = context_of.get(&e.to).map_or(-1, |c| c.0);
        let from = if e.from == GRAPH_INPUT { -1 } else { step_at(&step_of, e.from)? };
        let s = step_at(&step_of, e.to)? as usize;
        steps.get_mut(s).ok_or(Fail::Range)?.notes.push(NoteSource { step: from, edge: k as u32, draining: e.draining, peers: Vec::new(), channel });
    }
    // A part's connections share its note limit: each knows the others (none draining).
    let part = |edge: u32| input.notes.get(edge as usize).map_or(0, |e| if e.zones != 0 { e.part } else { 0 });
    let parted: Vec<(u32, u32)> =
        steps.iter().flat_map(|s| s.notes.iter()).filter(|o| part(o.edge) != 0 && !o.draining).map(|o| (part(o.edge), o.edge)).collect();
    for source in steps.iter_mut().flat_map(|s| s.notes.iter_mut()) {
        let p = part(source.edge);
        if p != 0 && !source.draining {
            source.peers.extend(parted.iter().filter(|o| o.0 == p).map(|o| o.1));
        }
    }
    // The budget's lanes (RFC 0045): the steps rendering on one thread share one.
    let mut lanes: BTreeMap<u32, u32> = BTreeMap::new();
    for step in steps.iter_mut() {
        let lane = at(step.node)?.lane;
        step.in_process = lane == 0;
        let n = lanes.len() as u32;
        step.lane = *lanes.entry(lane).or_insert(n);
    }
    for i in 0..steps.len() {
        let sources: Vec<(i32, f32)> = steps[i].sources.iter().map(|r| (r.source, r.gain)).collect();
        for (source, gain) in sources {
            let Ok(source) = usize::try_from(source) else { continue };
            let links = &mut steps.get_mut(source).ok_or(Fail::Range)?.next;
            match links.iter_mut().find(|l| l.step as usize == i) {
                None => links.push(Link { step: i as u32, gain: gain.abs() }),
                Some(l) => l.gain = max(l.gain, gain.abs()),
            }
        }
    }
    for (k, &from) in input.taps.iter().enumerate() {
        if from != GRAPH_INPUT && !has(from) {
            continue; // removed since
        }
        out.taps.push((k as u32, if from == GRAPH_INPUT { -1 } else { step_at(&step_of, from)? }));
    }
    for (k, nodes) in input.harmonies.iter().enumerate() {
        for node in nodes {
            if let Some(&s) = step_of.get(node) {
                steps.get_mut(s as usize).ok_or(Fail::Range)?.harmony = k as i32;
            }
        }
    }

    // The note connection a lane's per-note events address: the target's from the lane's node, if any.
    let edge_at: BTreeMap<Edge, u32> = input.notes.iter().enumerate().map(|(k, e)| ((e.from, e.to), k as u32)).collect();
    let route_of = |edge: u32| input.notes.get(edge as usize).map(|e| e.route);
    let note_source_of = |target: &Step, edge: Edge| -> i16 {
        let Some(&e) = edge_at.get(&edge) else { return -1 };
        target.notes.iter().position(|n| route_of(n.edge) == route_of(e)).map_or(-1, |i| i as i16)
    };
    let find_param = |node: u32, id: u32| at(node).map(|n| n.params.iter().find(|q| q.id == id));
    // A missing source is step 0, as the C++'s map operator[] makes it (never: the graph drops a removed node's lanes).
    let index = |step_of: &BTreeMap<u32, i32>, id: u32| step_of.get(&id).copied().unwrap_or(0);
    let lane_route = |source: u32, lane: u32, target: u32, param: u32, p: &Param, control: i32, steps: &mut Vec<Step>| -> Result<(), Fail> {
        let t = index(&step_of, target);
        let notes = note_source_of(steps.get(t as usize).ok_or(Fail::Range)?, (source, target));
        let channel = context_of.get(&target).map_or(-1, |c| c.0);
        let s = index(&step_of, source) as usize;
        steps.get_mut(s).ok_or(Fail::Range)?.routes.push(LaneRoute {
            lane,
            target: t,
            param,
            minimum: p.minimum,
            maximum: p.maximum,
            stepped: p.stepped,
            notes,
            channel,
            control,
        });
        steps.get_mut(t as usize).ok_or(Fail::Range)?.lanes_in = true;
        Ok(())
    };
    for m in &input.mappings {
        let Some(p) = find_param(m.target, m.param)? else { continue }; // the plugin no longer has it
        lane_route(m.source, m.lane, m.target, m.param, p, -1, steps)?;
    }
    for (g, from) in input.controls.iter().enumerate() {
        for (k, t) in from.targets.iter().enumerate() {
            let Some(p) = find_param(t.target, t.param)?.filter(|p| !p.readonly) else { continue };
            lane_route(from.source, from.lane, t.target, t.param, p, out.controls.len() as i32, steps)?;
            out.controls.push((g as u32, k as u32));
        }
    }
    // A step can be played (never rested under OSCAIRN_WORKER_REST=disabled) when a note can reach it (a note connection not
    // draining, from the input or a step that can be played), audio comes from the input or such a step, lanes reach it, or
    // nothing comes into it at all (it sounds on its own). Steps come after their sources.
    let mut playable = vec![false; steps.len()];
    for (i, s) in steps.iter().enumerate() {
        let can = |from: i32| usize::try_from(from).map_or(true, |f| f >= i || playable[f]);
        playable[i] = s.lanes_in
            || (s.notes.is_empty() && s.sources.is_empty())
            || s.notes.iter().any(|n| !n.draining && can(n.step))
            || s.sources.iter().any(|r| can(r.source));
    }
    // A period only for a lane every plugin of which is a block late: one on time beside them must be done within the allowance.
    let lane_of: Vec<u32> = steps.iter().map(|s| s.lane).collect();
    for (i, step) in steps.iter_mut().enumerate() {
        step.late = lane_of.iter().zip(&late).all(|(&l, &late)| l != step.lane || late);
        step.may_rest = input.worker_rest == 1 /* all */ || (input.worker_rest == 0 /* disabled */ && !playable[i]);
    }
    out.lanes = lanes.len() as u32;
    Ok(())
}

/// std::max's: the first unless the second is greater (a NaN gain keeps what is there).
fn max(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}

/// Plans `input` (graph_plan.h's bytes) into an Output's bytes; None when the input cannot be read.
fn plan_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let mut reader = Reader(input);
    let input = reader.input()?;
    if !reader.0.is_empty() {
        return None;
    }
    let mut out = Output::default();
    let fail = plan(&input, &mut out).err();
    let mut w = Writer::default();
    w.output(&out, fail.as_ref());
    Some(w.0)
}

/// # Safety
/// `input` points at `length` readable bytes and `size` at a writable size. The bytes returned (null when the input
/// cannot be read) are freed by rust_graph_plan_free with that size.
#[no_mangle]
pub unsafe extern "C" fn rust_graph_plan(input: *const u8, length: usize, size: *mut usize) -> *mut u8 {
    // SAFETY: the caller's contract.
    let input = unsafe { std::slice::from_raw_parts(input, length) };
    let Some(out) = plan_bytes(input) else { return std::ptr::null_mut() };
    let out = out.into_boxed_slice();
    // SAFETY: the caller's contract.
    unsafe { *size = out.len() };
    Box::into_raw(out).cast()
}

/// # Safety
/// `output` and `size` as rust_graph_plan returned them, or null.
#[no_mangle]
pub unsafe extern "C" fn rust_graph_plan_free(output: *mut u8, size: usize) {
    if !output.is_null() {
        // SAFETY: a boxed slice of `size` bytes rust_graph_plan made.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(output, size)) });
    }
}

#[cfg(test)]
#[path = "plan_diff.rs"]
mod diff;

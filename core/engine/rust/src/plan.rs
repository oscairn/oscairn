// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0049 step 1: the graph's plan compiler (Graph::compile) in Rust, over plain data: an
//! Input (the staged topology, what the plugins say of themselves) and an Output. Control thread; nothing here panics on
//! any input: what cannot be read or planned is an error.

use std::collections::BTreeMap;

const GRAPH_INPUT: u32 = 0xFFFF_FFFE;
const GRAPH_OUTPUT: u32 = 0xFFFF_FFFF;
const RING_OUT_PORT: u32 = 0xFFFF_FFFE;
const RING_OUT_CHANNELS: u32 = 4;
const MAX_GROUP_ROUTES: u32 = 64; // PluginHost::maxGroupRoutes
const BAD_CHANNELS: u32 = 0xFFFF_FFFF;
const GAIN_MUTE: u32 = 0x100; // Graph::gainMute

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
    pub(crate) context_bus_channels: u32,
    pub(crate) context: bool,
    pub(crate) engine: u32,
    pub(crate) bus: u32,
    pub(crate) channel: u16,
    pub(crate) engine_inputs: u32,
    pub(crate) engine_outputs: u32,
    pub(crate) engine_buses: Vec<(u32, u32)>,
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
/// A parameter, or with GRAPH_OUTPUT as its target a live gain: `param` its slot, with GAIN_MUTE its mute.
#[derive(Default)]
pub(crate) struct ControlTarget {
    pub(crate) target: u32,
    pub(crate) param: u32,
    pub(crate) yields: bool,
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
    pub(crate) delays: bool, // a lane on what its plugin follows arrives late (run.rs's LANE_DELAY); else such a lane is a cycle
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
    pub(crate) delayed: bool,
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
    pub(crate) context_bus_channels: u32,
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

type Edge = (u32, u32);

/// Whether `node` hears `other`: its sound, or that of what `other`'s sound or notes reach.
pub fn hears(audio: &[Edge], notes: &[Edge], node: u32, other: u32) -> bool {
    let (mut pending, mut seen) = (vec![other], std::collections::BTreeSet::from([other]));
    while let Some(id) = pending.pop() {
        if audio.contains(&(id, node)) {
            return true;
        }
        pending.extend(audio.iter().chain(notes).filter(|e| e.0 == id).map(|e| e.1).filter(|&to| seen.insert(to)));
    }
    false
}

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
        mapping_edges.extend(c.targets.iter().filter(|t| t.target != GRAPH_OUTPUT && !t.yields).map(|t| led(c.source, t.target)));
    }
    // Issue 890: a lane on a plugin whose sound its own hears (an envelope follower on its part's synth) is delayed, so its
    // target need not wait for it. Any other loop stays one.
    let mut delayed: std::collections::BTreeSet<Edge> = std::collections::BTreeSet::new();
    if input.delays {
        let lanes: std::collections::BTreeSet<Edge> = mapping_edges.iter().copied().filter(|&e| internal(e)).collect();
        delayed.extend(lanes.into_iter().filter(|&(source, target)| hears(&audio_dependencies, &note_dependencies, source, target)));
        mapping_edges.retain(|e| !delayed.contains(e));
    }
    // A live gain a lane moves: every step whose input it scales comes after the lane's. One that would close a cycle (the
    // lane's plugin hears what it would move), or that scales nothing, is left out: that gain follows only the Session. So does a
    // parameter that yields.
    let mut kept: std::collections::BTreeSet<(usize, usize)> = std::collections::BTreeSet::new(); // the lane and its target, by place
    let mut parameters: BTreeMap<Edge, bool> = BTreeMap::new(); // each yielding parameter's edge, and whether it is kept
    let mut gains: Vec<u8> = Vec::new();
    for (g, c) in input.controls.iter().enumerate() {
        for (k, t) in c.targets.iter().enumerate().filter(|(_, t)| t.target == GRAPH_OUTPUT || t.yields) {
            let gain = t.target == GRAPH_OUTPUT;
            let edge = led(c.source, t.target);
            if let Some(&keep) = parameters.get(&edge).filter(|_| !gain) {
                if keep {
                    kept.insert((g, k));
                }
                continue;
            }
            let slot = (t.param & 0xff) as u8;
            let edges: Vec<Edge> = if gain {
                input.routes.iter().filter(|r| slot != 0 && r.live.contains(&slot)).map(|r| led(c.source, r.to.node)).collect()
            } else {
                vec![edge]
            };
            let mut pending: Vec<u32> = edges.iter().filter(|&&e| internal(e)).map(|e| e.1).collect();
            let mut seen: std::collections::BTreeSet<u32> = pending.iter().copied().collect();
            while let Some(id) = pending.pop() {
                let next = [&audio_dependencies, &note_dependencies, &mapping_edges].into_iter().flatten().filter(|&&e| e.0 == id && internal(e));
                pending.extend(next.map(|e| e.1).filter(|&to| seen.insert(to)));
            }
            let keep = !edges.is_empty() && has(c.source) && !seen.contains(&lead_of(c.source));
            if !gain {
                parameters.insert(edge, keep);
            }
            if !keep {
                continue;
            }
            mapping_edges.extend(edges);
            kept.insert((g, k));
            if gain {
                gains.push(slot);
            }
        }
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
                // A route a lane's gain scales is mixed here, not in the worker's round trip: its curve is the engine's.
                joins &= !input.routes.iter().any(|r| r.to.node == id && r.live.iter().any(|s| gains.contains(s)));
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
            step.context_bus_channels = node.context_bus_channels;
            for (&other, &l) in &lead {
                if l != id {
                    continue;
                }
                let n = at(other)?;
                let &(offset, channels) = node.engine_buses.get(n.bus as usize).ok_or(Fail::Range)?;
                step.contexts.push(Context { node: other, channel: n.channel as i16, offset, channels });
                context_of.insert(other, (n.channel as i16, offset));
                step_of.insert(other, steps.len() as i32);
            }
        }
        // The ring-out buffer's four channels, after the node's own (and context buses, if any), while routed.
        step.ring_out = input.routes.iter().any(|r| r.from.node == id && r.from.port == RING_OUT_PORT);
        if step.ring_out {
            if !step.shared {
                step.context_bus_channels = node.context_bus_channels;
                step.audio_outputs = step.audio_outputs.wrapping_add(node.context_bus_channels);
            }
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
                return Ok(n.audio_outputs.wrapping_add(n.context_bus_channels).wrapping_add(e.channel));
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
            delayed: delayed.contains(&led(source, target)),
        });
        steps.get_mut(t as usize).ok_or(Fail::Range)?.lanes_in = true;
        Ok(())
    };
    // A plugin switched off (or going) moves nothing: its lanes reach no parameter and no gain (#918).
    let off = |source: u32| nodes.get(&source).is_some_and(|n| n.retiring);
    for m in input.mappings.iter().filter(|m| !off(m.source)) {
        let Some(p) = find_param(m.target, m.param)? else { continue }; // the plugin no longer has it
        lane_route(m.source, m.lane, m.target, m.param, p, -1, steps)?;
    }
    for (g, from) in input.controls.iter().enumerate().filter(|(_, from)| !off(from.source)) {
        for (k, t) in from.targets.iter().enumerate() {
            if (t.target == GRAPH_OUTPUT || t.yields) && !kept.contains(&(g, k)) {
                continue;
            }
            if t.target == GRAPH_OUTPUT {
                let s = index(&step_of, from.source) as usize;
                steps.get_mut(s).ok_or(Fail::Range)?.routes.push(LaneRoute {
                    lane: from.lane,
                    target: -1,
                    param: t.param & 0xff,
                    minimum: 0.0,
                    maximum: 1.0,
                    stepped: t.param & GAIN_MUTE != 0,
                    notes: -1,
                    channel: -1,
                    control: out.controls.len() as i32,
                    delayed: false,
                });
                out.controls.push((g as u32, k as u32));
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: u8 = 5;
    fn node(id: u32) -> Node {
        let port = || vec![Port { id: 0, channels: 2 }];
        Node { id, host: id, group: id, engine: id, lane: id, audio_inputs: 2, audio_outputs: 2, inputs: port(), outputs: port(), engine_inputs: 2, engine_outputs: 2, ..Node::default() }
    }
    fn route(from: u32, to: u32, slot: u8) -> Route {
        let end = |node| Endpoint { node, port: 0, channel: 0 };
        Route { from: end(from), to: end(to), channels: 2, gain: 1.0, live: [slot, 0, 0, 0] }
    }
    /// `lane`'s lane 0 on SLOT, its level and its mute.
    fn moved(lane: u32) -> Vec<ControlLane> {
        let targets = [u32::from(SLOT), u32::from(SLOT) | GAIN_MUTE].map(|param| ControlTarget { target: GRAPH_OUTPUT, param, yields: false });
        vec![ControlLane { source: lane, lane: 0, targets: targets.into() }]
    }
    fn planned(nodes: Vec<Node>, routes: Vec<Route>, controls: Vec<ControlLane>, worker_groups: bool) -> Output {
        let port = || vec![Port { id: 0, channels: 2 }];
        let input = Input { max_frames: 128, layout_inputs: port(), layout_outputs: port(), nodes, routes, controls, worker_groups, ..Input::default() };
        let mut out = Output::default();
        assert_eq!(plan(&input, &mut out), Ok(()));
        out
    }
    fn place(out: &Output, node: u32) -> usize {
        out.steps.iter().position(|s| s.node == node).expect("a step")
    }
    /// The gains `node`'s step moves: each slot, and whether its mute.
    fn gains(out: &Output, node: u32) -> Vec<(u32, bool)> {
        out.steps[place(out, node)].routes.iter().filter(|r| r.target < 0).map(|r| (r.param, r.stepped)).collect()
    }

    // Issue 812: the step whose input a lane-moved gain scales comes in a later wave than the lane's, though no wire joins them.
    #[test]
    fn a_step_a_lanes_gain_scales_comes_after_the_lane() {
        let wave = |out: &Output, n: u32| out.waves.iter().position(|&end| (place(out, n) as u32) < end);
        let nodes = || vec![node(3), node(9)];
        let still = planned(nodes(), vec![route(GRAPH_INPUT, 3, SLOT)], vec![], false);
        assert_eq!(wave(&still, 9), wave(&still, 3), "one wave without the lane");
        let out = planned(nodes(), vec![route(GRAPH_INPUT, 3, SLOT)], moved(9), false);
        assert!(wave(&out, 9) < wave(&out, 3), "{:?}", out.waves);
        assert_eq!(gains(&out, 9), [(5, false), (5, true)]);
    }

    // Nor does it render in its source's group, whose worker mixes the route itself.
    #[test]
    fn a_route_a_lane_moves_is_never_mixed_in_a_worker() {
        let nodes = || {
            let grouped = |id| Node { groupable: true, lane: 1, ..node(id) };
            vec![node(9), grouped(2), grouped(3)]
        };
        let routes = || vec![route(9, 2, 0), route(2, 3, SLOT)]; // the group comes after the lane, so order alone would let it join
        let fused = |out: &Output| out.steps.iter().map(|s| s.fused.len()).sum::<usize>();
        assert_eq!(fused(&planned(nodes(), routes(), vec![], true)), 2, "grouped without the lane, a route a channel");
        assert_eq!(fused(&planned(nodes(), routes(), moved(9), true)), 0);
    }

    // A lane that would move what its own plugin hears, through others too, closes no cycle: it is left out, as is one
    // on a gain no route has.
    #[test]
    fn a_lanes_gain_never_closes_a_cycle() {
        let out = planned(vec![node(3), node(9)], vec![route(GRAPH_INPUT, 3, SLOT), route(3, 9, 0)], moved(9), false);
        assert_eq!((out.steps.len(), gains(&out, 9)), (2, vec![]));
        let out = planned(vec![node(3), node(9)], vec![route(GRAPH_INPUT, 3, 6)], moved(9), false);
        assert_eq!(gains(&out, 9), []);
    }

    // Issue 890: a lane on the plugin its own hears is delayed, through a note effect and an effect between them too, and its
    // target renders first. A lane on its own plugin, a loop of notes or through another lane, and one where nothing delays,
    // are cycles still.
    #[test]
    fn a_lane_on_what_its_plugin_hears_is_delayed() {
        let with = |id| Node { params: vec![Param { id: 1, minimum: 0.0, maximum: 1.0, stepped: false, readonly: false }], ..node(id) };
        let note = |from, to| NoteEdge { from, to, ..NoteEdge::default() };
        let lane = |source, target| Mapping { source, lane: 0, target, param: 1 };
        let run = |routes: Vec<Route>, notes: Vec<NoteEdge>, mappings: Vec<Mapping>, delays: bool| {
            let port = || vec![Port { id: 0, channels: 2 }];
            let nodes = [2, 3, 4, 9].map(with).into();
            let input = Input { max_frames: 128, layout_inputs: port(), layout_outputs: port(), nodes, routes, notes, mappings, delays, ..Input::default() };
            let mut out = Output::default();
            plan(&input, &mut out).map(|()| out)
        };
        // 2 plays 3, which goes through 4 to the follower, 9.
        let chain = || (vec![route(3, 4, 0), route(4, 9, 0)], vec![note(2, 3)]);
        for target in [2, 3, 4] {
            let out = run(chain().0, chain().1, vec![lane(9, target)], true).expect("a plan");
            let r = &out.steps[place(&out, 9)].routes[0];
            assert!(r.delayed && r.target as usize == place(&out, target) && place(&out, target) < place(&out, 9), "{target}");
            assert!(out.steps[place(&out, target)].lanes_in);
            assert_eq!(run(chain().0, chain().1, vec![lane(9, target)], false).err(), Some(Fail::Cycle), "{target}");
        }
        let out = run(chain().0, chain().1, vec![lane(2, 9)], true).expect("a plan");
        assert!(!out.steps[place(&out, 2)].routes[0].delayed, "a lane on what comes after is not late");
        assert_eq!(run(chain().0, chain().1, vec![lane(9, 9)], true).err(), Some(Fail::Cycle), "its own plugin");
        assert_eq!(run(vec![], vec![note(2, 3)], vec![lane(3, 2)], true).err(), Some(Fail::Cycle), "notes alone");
        assert_eq!(run(vec![], vec![], vec![lane(2, 3), lane(3, 2)], true).err(), Some(Fail::Cycle), "lanes alone");
        assert_eq!(run(vec![route(3, 9, 0), route(9, 3, 0)], vec![], vec![], true).err(), Some(Fail::Cycle), "sound");
    }

    // Issue 828: nor does a parameter a morph under the lane moves, whose scenes hold whatever the plugins had: it is left
    // out where an assignment would be refused, and one that closes none is there, after the lane.
    #[test]
    fn a_yielding_parameter_never_closes_a_cycle() {
        let with = |id| Node { params: vec![Param { id: 1, minimum: 0.0, maximum: 1.0, stepped: false, readonly: false }], ..node(id) };
        let nodes = || vec![with(3), with(9), with(4)];
        let to = |yields| vec![ControlLane { source: 9, lane: 0, targets: [3, 4, 4].map(|target| ControlTarget { target, param: 1, yields }).into() }];
        let routes = || vec![route(3, 9, 0)];
        let out = planned(nodes(), routes(), to(true), false);
        let reached: Vec<u32> = out.steps[place(&out, 9)].routes.iter().map(|r| out.steps[r.target as usize].node).collect();
        assert_eq!(reached, [4, 4]);
        assert!(place(&out, 4) > place(&out, 9));
        let port = || vec![Port { id: 0, channels: 2 }];
        let input = Input { max_frames: 128, layout_inputs: port(), layout_outputs: port(), nodes: nodes(), routes: routes(), controls: to(false), ..Input::default() };
        assert_eq!(plan(&input, &mut Output::default()), Err(Fail::Cycle));
    }

    // Issue 918: a plugin switched off (retiring) moves nothing, by a control's lane or a direct mapping.
    #[test]
    fn a_retiring_plugins_lanes_reach_nothing() {
        let with = |id| Node { params: vec![Param { id: 1, minimum: 0.0, maximum: 1.0, stepped: false, readonly: false }], ..node(id) };
        let mapped = |retiring| {
            let port = || vec![Port { id: 0, channels: 2 }];
            let controls = vec![ControlLane { source: 9, lane: 0, targets: vec![ControlTarget { target: 3, param: 1, yields: false }] }];
            let input = Input {
                max_frames: 128,
                layout_inputs: port(),
                layout_outputs: port(),
                nodes: vec![with(3), with(4), Node { retiring, ..with(9) }],
                routes: vec![route(GRAPH_INPUT, 3, SLOT)],
                controls,
                mappings: vec![Mapping { source: 9, lane: 1, target: 4, param: 1 }],
                ..Input::default()
            };
            let mut out = Output::default();
            assert_eq!(plan(&input, &mut out), Ok(()));
            (out.steps[place(&out, 9)].routes.len(), out.steps.iter().filter(|s| s.lanes_in).count())
        };
        assert_eq!(mapped(false), (2, 2), "on: the control's target and the mapping's");
        assert_eq!(mapped(true), (0, 0), "off: neither");
    }
}

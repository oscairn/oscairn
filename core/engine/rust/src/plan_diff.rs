// SPDX-License-Identifier: AGPL-3.0-or-later
//! engine-graph-diff: the planner (plan.rs) on random graphs (shared engines, plugin groups and riders, ring-out routes, parts
//! sharing a note limit, lanes and controls, taps, harmonies, bad routes and cycles), whose plans the C++ it replaced gave
//! byte for byte, held to their digests (graph-vectors/engine-graph-diff.digests).

use super::*;
use crate::digests::{Digests, Rng};

// The bytes the C++ plans were recorded in: an Input read, an Output written.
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
            delays: false, // the C++ refused every such lane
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
                Some(ControlLane { source: r.u32()?, lane: r.u32()?, targets: r.list(|r| Some(ControlTarget { target: r.u32()?, param: r.u32()?, yields: false }))? })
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
    /// The recorded Output: a plan, or its error with the costs made before it.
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

/// Plans `input` (the recorded bytes) into an Output's bytes; None when the input cannot be read.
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

/// Plans `input` into the Output's bytes.
fn planned(input: &Input) -> (Vec<u8>, Option<Fail>, Output) {
    let mut out = Output::default();
    let fail = plan(input, &mut out).err();
    let mut w = Writer::default();
    w.output(&out, fail.as_ref());
    (w.0, fail, out)
}

fn random_input(rng: &mut Rng) -> Input {
    let mut input = Input { ramped: rng.chance(20), worker_groups: rng.chance(80), worker_rest: rng.draw(3) as u8, ..Input::default() };
    input.max_frames = if rng.chance(90) { 256 } else { 16384 };
    input.layout_inputs = vec![Port { id: 0, channels: 2 }];
    if rng.chance(30) {
        input.layout_inputs.push(Port { id: 7, channels: 1 });
    }
    input.layout_outputs = vec![Port { id: 0, channels: 2 }];
    if rng.chance(30) {
        input.layout_outputs.push(Port { id: 3, channels: 2 });
    }
    let count = rng.draw(9);
    let engines = 1 + rng.draw(3);
    let hosts = 3 + rng.draw(12);
    let mut ids: Vec<u32> = Vec::new();
    let mut id = 0;
    for i in 0..count {
        id += 1 + rng.draw(3);
        ids.push(id);
        let mut n = Node { id, ..Node::default() };
        let host = rng.draw(hosts);
        n.host = if rng.chance(85) { 100 + i } else { host };
        let group = rng.draw(4);
        n.group = if rng.chance(80) { 200 + i } else { group };
        n.retiring = rng.chance(15);
        let ports = rng.draw(3);
        for p in 0..ports {
            let channels = 1 + rng.draw(2);
            n.inputs.push(Port { id: p * 2, channels });
            n.audio_inputs += channels;
        }
        let outs = 1 + rng.draw(2);
        for p in 0..outs {
            let channels = 1 + rng.draw(2);
            n.outputs.push(Port { id: p * 3, channels });
            n.audio_outputs += channels;
        }
        if rng.chance(6) {
            // a group's route limit
            let wide = 63 + rng.draw(3);
            n.inputs.push(Port { id: 8, channels: wide });
            n.audio_inputs += wide;
            n.outputs.push(Port { id: 9, channels: wide });
            n.audio_outputs += wide;
        }
        if rng.chance(5) {
            n.audio_outputs += 1; // held channels no longer the host's
        }
        n.rings_out = rng.chance(25);
        n.context = rng.chance(30);
        if n.context {
            n.engine = rng.draw(engines);
            let buses = 1 + rng.draw(3);
            for _ in 0..buses {
                let channels = 1 + rng.draw(2);
                n.engine_buses.push(channels);
                n.engine_outputs += channels;
            }
            n.bus = rng.draw(buses);
            if rng.chance(2) {
                n.bus = buses; // past the engine's buses
            }
            n.channel = rng.draw(16) as u16;
            n.engine_inputs = 2;
            if rng.chance(3) {
                n.engine_inputs = BAD_CHANNELS;
            }
        }
        n.lane = rng.draw(3);
        n.groupable = rng.chance(70);
        n.late = rng.chance(30);
        input.nodes.push(n);
    }
    // The same node, or two sounds of one engine.
    let one_step = |nodes: &[Node], a: u32, b: u32| {
        let x = nodes.iter().rev().find(|n| n.id == a);
        let y = nodes.iter().rev().find(|n| n.id == b);
        a == b || matches!((x, y), (Some(x), Some(y)) if x.context && y.context && x.engine == y.engine)
    };
    // Mostly forward edges (from a lower ID), some back: cycles now and then.
    let node = |rng: &mut Rng, external: bool, end: u32| {
        if ids.is_empty() || (external && rng.chance(25)) {
            return end;
        }
        ids[rng.draw(ids.len() as u32) as usize]
    };
    // A port and its channels at the endpoint.
    let port = |rng: &mut Rng, input: &Input, n: u32, source: bool| -> (u32, u32) {
        if n == GRAPH_INPUT || n == GRAPH_OUTPUT {
            let layout = if n == GRAPH_INPUT { &input.layout_inputs } else { &input.layout_outputs };
            let k = rng.draw(layout.len() as u32) as usize;
            return (layout[k].id, layout[k].channels);
        }
        if let Some(x) = input.nodes.iter().find(|x| x.id == n) {
            if source && x.rings_out && rng.chance(20) {
                return (RING_OUT_PORT, RING_OUT_CHANNELS);
            }
            let ports = if source { &x.outputs } else { &x.inputs };
            if ports.is_empty() || rng.draw(1000) < 4 {
                return (99, 2); // no such port
            }
            let k = rng.draw(ports.len() as u32) as usize;
            return (ports[k].id, ports[k].channels);
        }
        (0, 2)
    };
    let routes = rng.draw(14);
    for _ in 0..routes {
        let mut r = Route::default();
        r.from.node = node(rng, true, GRAPH_INPUT);
        r.to.node = node(rng, true, GRAPH_OUTPUT);
        if rng.draw(1000) < 4 {
            r.to.node = 1000; // a node that is not there
        }
        if r.from.node != GRAPH_INPUT && r.to.node != GRAPH_OUTPUT && r.from.node > r.to.node && rng.chance(97) {
            std::mem::swap(&mut r.from.node, &mut r.to.node);
        }
        if one_step(&input.nodes, r.from.node, r.to.node) && rng.chance(95) {
            continue; // one step: a cycle
        }
        let (fp, fc) = port(rng, &input, r.from.node, true);
        let (tp, tc) = port(rng, &input, r.to.node, false);
        r.from.port = fp;
        r.to.port = tp;
        r.channels = 1 + rng.draw(2);
        r.from.channel = rng.draw(fc);
        r.to.channel = rng.draw(tc);
        if rng.chance(97) {
            r.from.channel = 0;
            r.to.channel = 0;
            r.channels = fc.min(tc);
        }
        let gain = rng.draw(33);
        r.gain = (gain as f64 - 16.0) / 4.0;
        for l in &mut r.live {
            let slot = rng.draw(4);
            *l = if rng.chance(30) { slot as u8 } else { 0 };
        }
        input.routes.push(r);
    }
    let mut notes: BTreeMap<(u32, u32), NoteEdge> = BTreeMap::new();
    let edges = rng.draw(10);
    for i in 0..edges {
        let mut e = NoteEdge { from: node(rng, true, GRAPH_INPUT), ..NoteEdge::default() };
        e.to = node(rng, false, 0);
        if e.from != GRAPH_INPUT && e.from > e.to && rng.chance(97) {
            std::mem::swap(&mut e.from, &mut e.to);
        }
        if one_step(&input.nodes, e.from, e.to) && rng.chance(95) {
            continue;
        }
        if e.to == GRAPH_INPUT {
            continue;
        }
        let route = rng.draw(20);
        e.route = if rng.chance(90) { 300 + i } else { route };
        e.zones = rng.draw(3);
        e.part = rng.draw(3);
        e.draining = rng.chance(20);
        notes.insert((e.from, e.to), e);
    }
    input.notes = notes.into_values().collect();
    let mut mappings: BTreeMap<(u32, u32), Mapping> = BTreeMap::new();
    let mut controls: BTreeMap<(u32, u32), ControlLane> = BTreeMap::new();
    let lanes = if ids.len() > 1 { rng.draw(5) } else { 0 };
    for _ in 0..lanes {
        let mut source = node(rng, false, 0);
        let mut target = node(rng, false, 0);
        if source == target {
            continue;
        }
        if source > target && rng.chance(97) {
            std::mem::swap(&mut source, &mut target);
        }
        for x in input.nodes.iter_mut().filter(|x| x.id == target && x.params.is_empty()) {
            let params = 1 + rng.draw(4);
            for p in 0..params {
                let stepped = rng.chance(30);
                let readonly = rng.chance(15);
                // -0.0 for the first: the recorded plans hold its bits
                x.params.push(Param { id: p, minimum: -(p as f64), maximum: 2.0 + p as f64, stepped, readonly });
            }
        }
        let lane = rng.draw(3);
        let param = rng.draw(5);
        if rng.chance(50) {
            mappings.insert((source, lane), Mapping { source, lane, target, param });
        } else {
            controls.entry((source, lane)).or_default().targets.push(ControlTarget { target, param, yields: false });
        }
        let c = controls.entry((source, lane)).or_default();
        c.source = source;
        c.lane = lane;
    }
    input.mappings = mappings.into_values().collect();
    input.controls = controls.into_values().filter(|c| !c.targets.is_empty()).collect();
    let taps = rng.draw(3);
    for _ in 0..taps {
        let from = node(rng, true, GRAPH_INPUT);
        input.taps.push(if rng.chance(5) { 1000 } else { from });
    }
    let harmonies = rng.draw(3);
    for _ in 0..harmonies {
        let members = rng.draw(3);
        let h = (0..members).map(|_| node(rng, true, 1000)).collect();
        input.harmonies.push(h);
    }
    input
}

/// Two rules the random graphs reach too seldom, built by hand: a group's route limit taken at exactly its 64 channels,
/// and a lane's per-note events addressing the first of the target's connections that shares its ledger.
fn built_graph() -> Input {
    let node = |id: u32, channels: u32| Node {
        id,
        host: id,
        group: id,
        lane: 1,
        groupable: true,
        inputs: vec![Port { id: 0, channels }],
        outputs: vec![Port { id: 0, channels }],
        audio_inputs: channels,
        audio_outputs: channels,
        ..Node::default()
    };
    let mut input = Input { worker_groups: true, max_frames: 256, layout_inputs: vec![Port { id: 0, channels: 2 }], layout_outputs: vec![Port { id: 0, channels: 2 }], ..Input::default() };
    input.nodes = vec![node(1, 64), node(2, 64), node(3, 2)];
    input.nodes[2].params = vec![Param { id: 5, minimum: 0.0, maximum: 1.0, stepped: false, readonly: false }];
    input.routes.push(Route { from: Endpoint { node: 1, port: 0, channel: 0 }, to: Endpoint { node: 2, port: 0, channel: 0 }, channels: 64, gain: 1.0, live: [0; 4] });
    // one ledger for both (as takeNotes can leave)
    input.notes = vec![NoteEdge { from: 1, to: 3, route: 7, ..NoteEdge::default() }, NoteEdge { from: 2, to: 3, route: 7, ..NoteEdge::default() }];
    input.mappings = vec![Mapping { source: 2, lane: 0, target: 3, param: 5 }];
    input
}

#[test]
fn plans_replay_the_recorded_digests() {
    let mut rng = Rng::new();
    let mut d = Digests::new();
    let fold = |d: &mut Digests, plan: &[u8]| {
        d.add(plan.len() as u32);
        d.bytes(plan);
    };
    {
        let (bytes, fail, out) = planned(&built_graph());
        fold(&mut d, &bytes);
        d.end();
        let lane = out.steps.iter().find(|s| s.node == 2);
        assert!(
            fail.is_none() && out.grouped == [2] && lane.is_some_and(|l| l.routes.len() == 1 && l.routes[0].notes == 0),
            "built graph: node 2 should join node 1's group, and the lane address the target's first connection"
        );
    }
    // Random graphs, with what they reached counted: the generator must keep reaching every rule.
    let mut reached = [0usize; 15];
    for i in 0..200_000 {
        let input = random_input(&mut rng);
        let (bytes, fail, out) = planned(&input);
        fold(&mut d, &bytes);
        if i % 1000 == 999 {
            d.end();
        }
        match fail {
            Some(Fail::Cycle) => reached[1] += 1,
            Some(Fail::Invalid(_)) => reached[2] += 1,
            Some(Fail::Range) => reached[3] += 1,
            None => reached[0] += 1,
        }
        if fail.is_some() {
            continue;
        }
        reached[4] += !out.grouped.is_empty() as usize;
        reached[9] += !out.controls.is_empty() as usize;
        reached[10] += !out.taps.is_empty() as usize;
        for s in &out.steps {
            reached[5] += !s.fused.is_empty() as usize;
            reached[6] += !s.contexts.is_empty() as usize;
            reached[11] += (s.harmony >= 0) as usize;
            reached[12] += s.may_rest as usize;
            reached[13] += s.late as usize;
            reached[14] += s.ring_out as usize;
            reached[7] += s.notes.iter().filter(|n| !n.peers.is_empty()).count();
            reached[8] += s.routes.iter().filter(|r| r.notes >= 0).count();
        }
    }
    assert!(reached.iter().all(|&n| n >= 20), "the random graphs no longer reach every rule: {reached:?}");
    d.check("engine-graph-diff.digests");
}

/// The plans recorded from the C++ test suite (graph-vectors/suite.plans.tar.xz: each a u32 size then the Input's bytes, a u32
/// size then 8 bytes, the FNV-1a of the C++ plan's bytes): each input planned gives its recorded digest again. The archive is
/// unpacked by the system's tar (bsdtar reads xz itself; GNU tar needs xz installed); no crate here reads xz.
#[test]
fn suite_plans_give_their_recorded_digests() {
    let archive = format!("{}/suite.plans.tar.xz", crate::digests::GRAPH_VECTORS);
    let tar = std::process::Command::new("tar").args(["-xJOf", &archive, "suite.plans"]).output().expect("tar to run");
    assert!(tar.status.success(), "tar could not unpack {archive}: {}", String::from_utf8_lossy(&tar.stderr));
    let bytes = &tar.stdout[..];
    let mut at = 0;
    let mut next = || -> Option<&[u8]> {
        let size = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        let item = bytes.get(at + 4..at + 4 + size)?;
        at += 4 + size;
        Some(item)
    };
    let (mut count, mut differ) = (0usize, 0usize);
    let mut first = None;
    while let Some(input) = next() {
        let Some(recorded) = next() else { panic!("suite.plans is truncated after {count} plans") };
        assert_eq!(recorded.len(), 8, "plan {count}: a recorded digest is 8 bytes");
        let plan = plan_bytes(input).unwrap_or_else(|| panic!("plan {count}: the input cannot be read"));
        let mut d = Digests::new();
        d.bytes(&plan);
        if d.hash().to_le_bytes() != recorded {
            differ += 1;
            first.get_or_insert(count);
        }
        count += 1;
    }
    assert_eq!(at, bytes.len(), "suite.plans ends in a partial item after {count} plans");
    assert!(count > 1000, "suite.plans holds only {count} plans");
    println!("{count} recorded plans");
    assert_eq!(differ, 0, "{differ} of {count} recorded plans differ, the first is {first:?}");
}

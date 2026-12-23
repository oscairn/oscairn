// SPDX-License-Identifier: AGPL-3.0-or-later
//! engine-graph-edit-diff: the graph edits (edit.rs) on random edit sequences, held to the digests recorded from the C++ they
//! replaced (graph-vectors/engine-graph-edit-diff.digests): connections made, refused and taken apart, nodes removed and
//! shared, ring-out from a current graph, carried-over routes with frozen live gains, fades, the checks of note connections,
//! taps and harmonies, and which taps and harmonies keep their held notes. Every answer and the whole routes (gains bit
//! for bit) are folded after every edit.

use super::*;
use crate::digests::{Digests, Rng};
use std::collections::BTreeMap;

const INPUT: u32 = 0xFFFF_FFFE;
const OUTPUT: u32 = 0xFFFF_FFFF;
const RING_OUT: u32 = 0xFFFF_FFFE;

#[derive(Default, Clone)]
struct TNode {
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    main_in: Vec<u32>,
    main_out: Vec<u32>,
    rings_out: bool,
    retiring: bool,
    inc: u32,
    out: u32,
    notes_in: u32,
    notes_out: u32,
}
type Nodes = BTreeMap<u32, TNode>;

// The facts: `context` is the node table, read while an edit runs and changed only between edits.
fn node<'a>(context: *mut c_void, id: u32) -> Option<&'a TNode> {
    // SAFETY: the context is a live table (facts() below), not written during the call.
    unsafe { (*context.cast::<Nodes>()).get(&id) }
}
unsafe extern "C" fn exists(c: *mut c_void, id: u32) -> bool {
    node(c, id).is_some()
}
unsafe extern "C" fn ports(c: *mut c_void, id: u32, outputs: bool, out: *mut Port, capacity: u32) -> u32 {
    let Some(n) = node(c, id) else { return 0 };
    let p = if outputs { &n.outputs } else { &n.inputs };
    for (i, port) in p.iter().enumerate().take(capacity as usize) {
        // SAFETY: the edit gives room for `capacity` ports.
        unsafe { *out.add(i) = *port };
    }
    p.len() as u32
}
unsafe extern "C" fn main_ports(c: *mut c_void, id: u32, input: bool, out: *mut u32, capacity: u32) -> u32 {
    let Some(n) = node(c, id) else { return 0 };
    let m = if input { &n.main_in } else { &n.main_out };
    for (i, port) in m.iter().enumerate().take(capacity as usize) {
        // SAFETY: the edit gives room for `capacity` IDs.
        unsafe { *out.add(i) = *port };
    }
    m.len() as u32
}
unsafe extern "C" fn rings_out(c: *mut c_void, id: u32) -> bool {
    node(c, id).is_some_and(|n| n.rings_out)
}
unsafe extern "C" fn channels(c: *mut c_void, id: u32, outputs: bool) -> u32 {
    node(c, id).map_or(0, |n| if outputs { n.out } else { n.inc })
}
unsafe extern "C" fn retiring(c: *mut c_void, id: u32) -> bool {
    node(c, id).is_some_and(|n| n.retiring)
}
unsafe extern "C" fn note_ports(c: *mut c_void, id: u32, outputs: bool) -> u32 {
    node(c, id).map_or(0, |n| if outputs { n.notes_out } else { n.notes_in })
}
fn facts(nodes: &Nodes) -> Facts {
    Facts { context: (nodes as *const Nodes).cast_mut().cast(), exists, ports, main_ports, rings_out, channels, retiring, note_ports }
}

fn random_ports(rng: &mut Rng, total: &mut u32, most: u32) -> Vec<Port> {
    let mut ports = Vec::new();
    let count = rng.draw(most + 1);
    for p in 0..count {
        let channels = 1 + rng.draw(4);
        let id = p * 2 + rng.draw(2);
        ports.push(Port { id, channels });
        *total += channels;
    }
    ports.truncate(20);
    ports
}
fn random_nodes(rng: &mut Rng, nodes: &mut Nodes) {
    nodes.clear();
    let count = 1 + rng.draw(6);
    for i in 1..=count {
        let mut n = TNode::default();
        n.inputs = random_ports(rng, &mut n.inc, 2);
        let most = if rng.chance(5) { 18 } else { 2 }; // now and then more ports than the first ask's room
        n.outputs = random_ports(rng, &mut n.out, most);
        if rng.chance(5) {
            n.out += 1; // channels held no longer the host's
        }
        for p in &n.inputs {
            if rng.chance(70) {
                n.main_in.push(p.id);
            }
        }
        for p in &n.outputs {
            if rng.chance(70) {
                n.main_out.push(p.id);
            }
        }
        if rng.chance(5) {
            n.main_out.push(77); // a main port the host does not list
        }
        n.rings_out = rng.chance(30);
        n.retiring = rng.chance(30);
        n.notes_in = rng.draw(3);
        n.notes_out = rng.draw(3);
        nodes.insert(i, n);
    }
}
fn any_node(rng: &mut Rng, nodes: &Nodes, source: bool) -> u32 {
    if rng.chance(20) {
        return if source { INPUT } else { OUTPUT };
    }
    if rng.chance(3) {
        return if source { OUTPUT } else { INPUT };
    }
    if rng.chance(3) {
        return 99;
    }
    if nodes.is_empty() {
        return 99;
    }
    1 + rng.draw(nodes.len() as u32)
}
fn random_route(rng: &mut Rng, nodes: &Nodes) -> Route {
    let mut r = Route::default();
    r.from.node = any_node(rng, nodes, true);
    r.to.node = any_node(rng, nodes, false);
    let pick = |rng: &mut Rng, e: &mut Endpoint, source: bool| {
        let n = nodes.get(&e.node);
        if let Some(n) = n {
            if source && n.rings_out && rng.chance(25) {
                e.port = RING_OUT;
                e.channel = rng.draw(5);
                return;
            }
        }
        let ports = match n {
            None => vec![Port { id: 0, channels: 2 }],
            Some(n) if source => n.outputs.clone(),
            Some(n) => n.inputs.clone(),
        };
        let k = if ports.is_empty() { 0 } else { rng.draw(ports.len() as u32) as usize };
        e.port = if ports.is_empty() || rng.chance(3) { 9 } else { ports[k].id };
        e.channel = rng.draw(3);
    };
    pick(rng, &mut r.from, true);
    pick(rng, &mut r.to, false);
    r.channels = rng.draw(4);
    let gain = rng.draw(40);
    r.gain = match gain {
        0 => f64::NAN,
        1 => 17.0,
        2 => -16.0,
        _ => (gain as f64 - 20.0) / 3.0,
    };
    for l in &mut r.live {
        let slot = rng.draw(6);
        *l = if rng.chance(40) { slot as u8 } else { 0 };
    }
    if rng.chance(10) {
        for l in &mut r.live {
            *l = (1 + rng.draw(5)) as u8; // every live gain named: fade_from folds the last
        }
    }
    r
}
fn random_live(rng: &mut Rng) -> Vec<f32> {
    (0..256)
        .map(|_| match rng.draw(5) {
            0 => 0.0,
            1 => 1.0,
            v => v as f32 / 7.0,
        })
        .collect()
}
/// A NoteZone as note_zone.h defaults it.
pub(crate) fn cpp_zone() -> Zone {
    Zone {
        low_key: 0,
        high_key: 127,
        low_velocity: 0.0,
        high_velocity: 1.0,
        channels: 0xFFFF,
        transpose: 0,
        curve: 1.0,
        fixed_velocity: 0.0,
        sources: !0,
        max_notes: 0,
        part: 0,
        reserve: 0,
        priority: 0,
        pedals: 0,
        functions: 0,
    }
}
fn random_zones(rng: &mut Rng) -> Vec<Zone> {
    let count = rng.draw(10);
    (0..count)
        .map(|_| {
            let mut z = cpp_zone();
            z.part = rng.draw(3);
            let bad = rng.draw(30);
            match bad {
                0 => (z.low_key, z.high_key) = (100, 20),
                1 => z.high_key = 200,
                2 => z.curve = f64::NAN,
                3 => z.channels = 0,
                4 => z.fixed_velocity = 2.0,
                5 => z.transpose = -128,
                6 => (z.high_velocity, z.low_velocity) = (0.5, 0.7),
                7 => z.curve = 17.0,
                8 => z.curve = 16.0, // the largest valid
                _ => {}
            }
            let velocity = rng.draw(4);
            if bad > 8 {
                z.low_velocity = velocity as f64 / 8.0;
            }
            z
        })
        .collect()
}

fn routes_of(r: *const Routes) -> Vec<Route> {
    let mut data = std::ptr::null();
    // SAFETY: live routes and somewhere to write; copied before the next change.
    unsafe {
        let n = get(r, &mut data);
        slice(data, n).to_vec()
    }
}
fn fold(d: &mut Digests, r: *const Routes) {
    let x = routes_of(r);
    d.add(x.len() as u32);
    for e in &x {
        for end in [&e.from, &e.to] {
            d.add(end.node);
            d.add(end.port);
            d.add(end.channel);
        }
        d.add(e.channels);
        d.add(e.gain);
        for l in e.live {
            d.add(l);
        }
    }
}

#[test]
fn edits_replay_the_recorded_digests() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut d = Digests::new();
    let mut codes: BTreeMap<i32, usize> = BTreeMap::new();
    let mut nodes = Nodes::new();
    for graph in 0..3000 {
        random_nodes(&mut rng, &mut nodes);
        let mut ins = Vec::new();
        let layout_ins = rng.draw(3);
        for i in 0..layout_ins {
            let channels = 1 + rng.draw(2);
            ins.push(Port { id: i, channels });
        }
        let mut outs = vec![Port { id: 0, channels: 2 }];
        if rng.chance(30) {
            outs.push(Port { id: 3, channels: 1 });
        }
        // SAFETY: the port lists are live; each routes is destroyed once, below.
        let r = unsafe { [create(ins.as_ptr(), ins.len() as u32, outs.as_ptr(), outs.len() as u32), create(ins.as_ptr(), ins.len() as u32, outs.as_ptr(), outs.len() as u32)] };
        for _ in 0..120 {
            let g = if rng.chance(25) { 1 } else { 0 }; // the graph edited; the other is the current one ring-out and carry-over read
            let op = rng.draw(16);
            let (t, other) = (r[g], r[1 - g]);
            let mut a = 0i32;
            let mut x = 0u64;
            match op {
                0..=2 => {
                    let mut batch: Vec<Route> = (0..1 + rng.draw(3)).map(|_| Route::default()).collect();
                    for e in &mut batch {
                        *e = random_route(&mut rng, &nodes);
                    }
                    if rng.chance(60) {
                        for e in &mut batch {
                            if e.channels == 0 {
                                e.channels = 1;
                            }
                            if !e.gain.is_finite() || e.gain.abs() > 16.0 {
                                e.gain = 0.5;
                            }
                        }
                    }
                    let f = facts(&nodes);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    a = unsafe { connect(t, &f, batch.as_ptr(), batch.len() as u32) };
                }
                3 => {
                    let from = any_node(&mut rng, &nodes, true);
                    let to = any_node(&mut rng, &nodes, false);
                    let f = facts(&nodes);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    a = unsafe { connect_nodes(t, &f, from, to) };
                }
                4 => {
                    let have = routes_of(t);
                    let n = have.len() as u32;
                    let mut e = if n > 0 && rng.chance(70) { have[rng.draw(n) as usize] } else { random_route(&mut rng, &nodes) };
                    if rng.chance(50) {
                        e.channels = 1 + rng.draw(2);
                    }
                    if rng.chance(20) {
                        e.live[0] = rng.draw(6) as u8;
                    }
                    let live = rng.chance(50);
                    let f = facts(&nodes);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    a = unsafe { disconnect(t, &f, &e, live) };
                }
                5 => {
                    let from = any_node(&mut rng, &nodes, true);
                    let to = any_node(&mut rng, &nodes, false);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { disconnect_nodes(t, from, to) };
                }
                6 => {
                    let n = any_node(&mut rng, &nodes, true);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { erase_node(t, n) };
                }
                7 => {
                    let n = any_node(&mut rng, &nodes, true);
                    let f = facts(&nodes);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { share(t, &f, n) };
                }
                8 => {
                    let live = random_live(&mut rng);
                    let from = any_node(&mut rng, &nodes, true);
                    let node = any_node(&mut rng, &nodes, true);
                    let f = facts(&nodes);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    a = unsafe { ring_out(t, &f, other, live.as_ptr(), from, node, &mut x) };
                }
                9 => {
                    let live = random_live(&mut rng);
                    let mut ids = Vec::new();
                    for &id in nodes.keys() {
                        if rng.chance(50) {
                            ids.push(id);
                        }
                    }
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { carry_over(t, other, live.as_ptr(), ids.as_ptr(), ids.len() as u32) };
                }
                10 => {
                    let (mut a1, mut a2) = (Vec::new(), Vec::new());
                    for &id in nodes.keys() {
                        if rng.chance(40) {
                            a1.push(id);
                        }
                        if rng.chance(40) {
                            a2.push(id);
                        }
                    }
                    let slot = rng.draw(8) as u8;
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { fade_routes(t, a1.as_ptr(), a1.len() as u32, a2.as_ptr(), a2.len() as u32, slot) };
                }
                11 => {
                    let live = random_live(&mut rng);
                    let mut list = Vec::new();
                    for &id in nodes.keys() {
                        if rng.chance(40) {
                            list.push(id);
                        }
                    }
                    let slot = (1 + rng.draw(7)) as u8;
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { fade_from(t, list.as_ptr(), list.len() as u32, slot, live.as_ptr()) };
                }
                12 => {
                    let slot = rng.draw(6) as u8;
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { unfade(t, slot) };
                }
                13 => {
                    let n = any_node(&mut rng, &nodes, true);
                    let older = rng.chance(50);
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { drop_ring_out(t, n, older) };
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    x = unsafe { ring_out_routes(t, n) };
                }
                14 => {
                    // facts change under the routes: a node retires, rings out or goes
                    let n = if nodes.is_empty() { 99 } else { 1 + rng.draw(nodes.len() as u32) };
                    match rng.draw(3) {
                        0 => {
                            let e = nodes.entry(n).or_default();
                            e.retiring = !e.retiring;
                        }
                        1 => {
                            let e = nodes.entry(n).or_default();
                            e.rings_out = !e.rings_out;
                        }
                        _ => {
                            nodes.remove(&n);
                        }
                    }
                }
                _ => {
                    // the checks and the keep rules
                    let zones = random_zones(&mut rng);
                    let from = any_node(&mut rng, &nodes, true);
                    let to = any_node(&mut rng, &nodes, false);
                    let f = facts(&nodes);
                    if rng.chance(33) {
                        // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                        a = unsafe { check_notes(&f, from, to, zones.as_ptr(), zones.len() as u32) };
                    } else if rng.chance(50) {
                        let channel = rng.draw(19) as u8;
                        // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                        a = unsafe { check_tap(&f, from, zones.as_ptr(), zones.len() as u32, channel) };
                    } else {
                        let root = rng.draw(14) as u8;
                        let scale = rng.draw(4200) as u16;
                        // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                        a = unsafe { check_harmony(zones.as_ptr(), zones.len() as u32, root, scale) };
                    }
                    let no = rng.draw(5);
                    let nn = rng.draw(5);
                    let mut lists = [vec![], vec![]];
                    for (list, n) in lists.iter_mut().zip([no, nn]) {
                        for _ in 0..n {
                            let key = rng.draw(3);
                            let from = rng.draw(2);
                            let destination = rng.draw(2) as u64;
                            list.push(Tap { key, from, destination });
                        }
                    }
                    let [old, next] = lists;
                    let mut ka = vec![0i32; next.len()];
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { keep_taps(old.as_ptr(), old.len() as u32, next.as_ptr(), next.len() as u32, ka.as_mut_ptr()) };
                    for &v in &ka {
                        d.add(v);
                    }
                    let mut zone_sets: Vec<Vec<Zone>> = (0..3).map(|_| random_zones(&mut rng)).collect();
                    zone_sets.push(zone_sets[0].clone());
                    let (no, nn) = (rng.draw(4), rng.draw(4));
                    let mut lists = [vec![], vec![]];
                    for (list, n) in lists.iter_mut().zip([no, nn]) {
                        for _ in 0..n {
                            let key = rng.draw(3);
                            let input = rng.chance(50);
                            let z = &zone_sets[rng.draw(4) as usize];
                            list.push(Harmony { key, input, zones: z.as_ptr(), zone_count: z.len() as u32 });
                        }
                    }
                    let [hold, hnext] = lists;
                    let mut ha = vec![0i32; hnext.len()];
                    // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                    unsafe { keep_harmonies(hold.as_ptr(), hold.len() as u32, hnext.as_ptr(), hnext.len() as u32, ha.as_mut_ptr()) };
                    for &v in &ha {
                        d.add(v);
                    }
                    for &v in &ha {
                        *codes.entry(100 + (v >= 0) as i32).or_default() += 1;
                    }
                }
            }
            *codes.entry(a).or_default() += 1;
            d.add(a);
            d.add(x);
            fold(&mut d, r[0]);
            fold(&mut d, r[1]);
            if x != 0 {
                *codes.entry(if op == 8 { 200 } else { 201 }).or_default() += 1;
            }
            if rng.chance(2) {
                // a replacement's routes put back (Graph::replace on failure)
                let copy = routes_of(r[1 - g]);
                // SAFETY: live routes and arrays as long as their counts; the facts read `nodes`, which is not changed during a call.
                unsafe { set(t, copy.as_ptr(), copy.len() as u32) };
            }
        }
        if graph % 100 == 0 && !ins.is_empty() {
            // past the route limit: one route each way through different live gains
            for i in 0..4100u32 {
                let e = Route {
                    from: Endpoint { node: INPUT, port: ins[0].id, channel: 0 },
                    to: Endpoint { node: OUTPUT, port: 0, channel: 0 },
                    channels: 1,
                    gain: 0.5,
                    live: [i as u8, (i >> 8) as u8, 0, 0],
                };
                let f = facts(&nodes);
                // SAFETY: live routes and route; the facts read `nodes`, unchanged during the call.
                let a = unsafe { connect(r[0], &f, &e, 1) };
                *codes.entry(a).or_default() += 1;
                d.add(a);
            }
        }
        fold(&mut d, r[0]);
        for t in r {
            // SAFETY: each routes is destroyed once.
            unsafe { destroy(t) };
        }
        if graph % 10 == 9 {
            d.end();
        }
    }
    for code in 0..=HARMONY {
        assert!(codes.get(&code).copied().unwrap_or(0) >= 20, "the random edits no longer reach answer {code}");
    }
    let n = |c: i32| codes.get(&c).copied().unwrap_or(0);
    assert!(n(200) >= 10 && n(201) >= 10, "the random edits no longer lose routes in a ring-out or count ring-out routes");
    assert!(n(100) >= 20 && n(101) >= 20, "the random harmonies no longer both keep and start fresh");
    d.check("engine-graph-edit-diff.digests");
}

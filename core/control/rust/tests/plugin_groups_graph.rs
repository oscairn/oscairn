// SPDX-License-Identifier: AGPL-3.0-or-later
//! plugin_groups.cpp's routing cases on the Rust engine's Graph (RFC 0045): nodes of one worker process whose audio flows between
//! them render there in one round trip. Every routing case renders sample for sample and event for event as with groups off
//! (OSCAIRN_WORKER_GROUPS=0) in the same host, and as with a worker per plugin: a serial chain, a send tapped mid-chain, a split and
//! merge with gains, a live gain moving inside a group, a NaN through the output guard between nodes, audio from outside splitting
//! the group there, notes from the input, a note connection draining, a node retiring, a played change whose gains ramp and one
//! taking a plugin out of the path. Each case says which nodes it expects grouped. Then a host killed while a group plays.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::{Connection, Graph, GraphAudio, Listener, Port, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::{plugin_hosts, set_placement_policy, Event};
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const BLOCKS: u32 = 700;
const INST: &str = "org.kick.test.midi";
const FX: &str = "org.kick.test.effect";
const PERIOD: Duration = Duration::from_nanos((FRAMES as u64 * 1_000_000_000) / 48000);

fn place_in(worker: &str, hosts: u32, own: &[&str]) {
    let mut policy = oscairn_engine_core::placement_policy();
    policy.worker = worker.into();
    policy.hosts = hosts;
    policy.chain = false;
    policy.own_host = own.iter().map(|s| (*s).to_owned()).collect();
    set_placement_policy(policy);
}

/// Every event each node heard and sent, in order.
#[derive(Default)]
struct Log(Vec<String>);
impl Listener for Log {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        for e in events {
            let size = u32::from_le_bytes([e.0[0], e.0[1], e.0[2], e.0[3]]) as usize;
            self.0.push(format!("{node}{}{}@{}:{:?}", if emitted { ">" } else { "<" }, u16::from_le_bytes([e.0[10], e.0[11]]), u32::from_le_bytes([e.0[4], e.0[5], e.0[6], e.0[7]]), &e.0[..size.min(64)]));
        }
    }
}

struct Player {
    graph: Graph,
    audio: GraphAudio,
    buffer: Vec<f32>,
    input: Vec<f32>,
    log: Log,
    normal: String,
}
impl Player {
    fn new(normal: &str) -> Player {
        let (graph, audio) =
            Graph::with_layout(RATE, FRAMES as u32, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }]).map_err(|r| r.0).unwrap();
        Player { graph, audio, buffer: vec![0.0; 4 * FRAMES], input: vec![0.0; 2 * FRAMES], log: Log::default(), normal: normal.into() }
    }
    fn add(&mut self, id: &str) -> u32 {
        self.graph.add(&self.normal, id).unwrap()
    }
    fn notes(&mut self, to: u32) {
        self.graph.connect_notes(GRAPH_INPUT, to, &[]).map_err(|r| r.0).unwrap();
    }
    fn audio(&mut self, from: u32, to: u32, gain: f64, port: u32, live: [u8; 4]) {
        let (from_port, to_port) = (
            if from == GRAPH_INPUT { 0 } else { self.graph.node(from).unwrap().host.ports(false, |ps| ps[0].id) },
            if to == GRAPH_OUTPUT { port } else { self.graph.node(to).unwrap().host.ports(true, |ps| ps[0].id) },
        );
        self.graph.connect_audio(&Connection { from: (from, from_port, 0), to: (to, to_port, 0), channels: 2, gain, live }).map_err(|r| r.0).unwrap();
    }
    fn wire(&mut self, from: u32, to: u32) {
        self.audio(from, to, 1.0, 0, [0; 4]);
    }
    fn gain(&mut self, from: u32, to: u32, gain: f64) {
        self.audio(from, to, gain, 0, [0; 4]);
    }
    fn set_gain(&self, n: u32, v: f64) {
        self.graph.node(n).unwrap().host.set_parameter(7, v);
    }
    fn commit(&mut self, ramp: bool) {
        self.graph.commit(ramp).map_err(|r| r.0).unwrap();
    }
    fn play(&mut self, block: u32, events: &[Event]) {
        for i in 0..FRAMES {
            let v = if (300..360).contains(&block) { (0.01 * f64::from(block * FRAMES as u32 + i as u32)).sin() as f32 } else { 0.0 };
            self.input[i] = v;
            self.input[FRAMES + i] = v;
        }
        let (base, ins) = (self.buffer.as_mut_ptr(), [self.input.as_ptr(), self.input[FRAMES..].as_ptr()]);
        let outs: Vec<*mut f32> = (0..4).map(|c| base.wrapping_add(c * FRAMES)).collect();
        self.audio.begin_block();
        self.audio.process_with_listener(&ins, &outs, FRAMES as u32, None, events, None, Some(&mut self.log));
        self.graph.service();
    }
}
/// Notes, then a silence long enough for an idle worker to rest (its hold is 192 blocks), the input sounding through it, then
/// notes again.
fn notes(block: u32) -> Vec<Event> {
    if !(120..560).contains(&block) {
        if block.is_multiple_of(40) {
            return vec![Event::note(true, 60 + (block / 40 % 12) as i16, 0.8, 5, 0, 0)];
        }
        if block % 40 == 30 {
            return vec![Event::note(false, 60 + (block / 40 % 12) as i16, 0.0, 7, 0, 0)];
        }
    }
    Vec::new()
}

struct Take {
    audio: Vec<f32>,
    events: Vec<String>,
    grouped: Vec<bool>,
    /// Each plugin's blocks that were not played, and why: a difference names its cause.
    lost: String,
}
type Build = Box<dyn Fn(&mut Player) -> Vec<u32>>;
type Change = Box<dyn Fn(&mut Player, u32, &[u32])>;
struct Case {
    name: &'static str,
    build: Build,
    expected: Vec<bool>,
    change: Option<Change>,
}

fn take(worker: &str, normal: &str, c: &Case, hosts: u32, groups: bool) -> Take {
    place_in(worker, hosts, &[]);
    fixture_env("OSCAIRN_WORKER_GROUPS", if groups { None } else { Some("0") });
    let mut p = Player::new(normal);
    let nodes = (c.build)(&mut p);
    p.commit(false);
    let grouped = nodes.iter().map(|&n| p.graph.grouped(n)).collect();
    let mut audio = Vec::new();
    for b in 0..BLOCKS {
        if let Some(change) = &c.change {
            change(&mut p, b, &nodes);
        }
        p.play(b, &notes(b));
        audio.extend_from_slice(&p.buffer);
    }
    fixture_env("OSCAIRN_WORKER_GROUPS", None);
    let lost = p.graph.nodes().map(|(id, n)| {
        let s = n.host.worker_statistics();
        format!("{id}: silent {} late {} gate {} errors {} dropped {} restarts {}; ", s.silentBlocks, s.lateBlocks, s.controlSilences, s.processErrors, s.droppedEvents, s.restarts)
    });
    let lost = lost.collect();
    Take { audio, events: std::mem::take(&mut p.log.0), grouped, lost }
}

fn compare(worker: &str, normal: &str, c: &Case) {
    let (grouped, apart, own) = (take(worker, normal, c, 1, true), take(worker, normal, c, 1, false), take(worker, normal, c, 0, true));
    assert_eq!(grouped.grouped, c.expected, "{}: the nodes grouped as the rule says", c.name);
    assert!(!apart.grouped.iter().any(|g| *g) && !own.grouped.iter().any(|g| *g), "{}: none grouped with groups off or a worker each", c.name);
    for (other, what) in [(&apart, "with groups off"), (&own, "with a worker per plugin")] {
        let at = grouped.audio.iter().zip(&other.audio).position(|(a, b)| a.to_bits() != b.to_bits());
        assert!(at.is_none() && grouped.audio.len() == other.audio.len(), "{}: sample for sample as {what} (first differs at block {:?}, {:?} against {:?}; grouped {}| other {})", c.name, at.map(|a| a / (4 * FRAMES)),
            at.map(|a| grouped.audio[a]), at.map(|a| other.audio[a]), grouped.lost, other.lost);
        assert!(grouped.events == other.events, "{}: event for event as {what} ({} against {})", c.name, grouped.events.len(), other.events.len());
    }
    let loudest = grouped.audio.iter().filter(|x| x.is_finite()).fold(0f32, |m, x| m.max(x.abs()));
    assert!(loudest > 0.01, "{}: it sounds", c.name);
    eprintln!("{}: {} samples, {} events, grouped {} of {} as expected", c.name, grouped.audio.len(), grouped.events.len(), grouped.grouped.iter().filter(|g| **g).count(), grouped.grouped.len());
}

fn cases() -> Vec<Case> {
    let case = |name, expected: Vec<bool>, build: Build, change: Option<Change>| Case { name, build, expected, change };
    let groups = || std::env::var("OSCAIRN_WORKER_GROUPS").map_or(true, |v| v != "0") && oscairn_engine_core::placement_policy().hosts > 0;
    let mut lanes: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = std::sync::Arc::default();
    let _ = &mut lanes;
    vec![
        case("serial chain", vec![false, false, true, true], Box::new(|p| {
            let (i, a, b, c) = (p.add(INST), p.add(FX), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.wire(b, c); p.audio(c, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            p.set_gain(b, 0.8); p.set_gain(c, 0.3);
            vec![i, a, b, c]
        }), None),
        case("send tapped mid-chain", vec![false, true, true], Box::new(|p| {
            let (i, a, b, send) = (p.add(INST), p.add(FX), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]); p.gain(a, send, 0.25); p.audio(send, GRAPH_OUTPUT, 1.0, 1, [0; 4]); p.audio(a, GRAPH_OUTPUT, 0.5, 1, [0; 4]);
            vec![a, b, send]
        }), None),
        case("split and merge with gains", vec![false, true, true, true], Box::new(|p| {
            let (i, h, l, r, m) = (p.add(INST), p.add(FX), p.add(FX), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, h); p.wire(h, l); p.gain(h, r, 0.6); p.gain(l, m, 0.7); p.gain(r, m, 0.3); p.gain(h, m, 0.11); p.audio(m, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            p.set_gain(r, 0.2);
            vec![h, l, r, m]
        }), None),
        case("live gain inside a group", vec![false, true], Box::new(|p| {
            let (i, a, b) = (p.add(INST), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.audio(a, b, 0.9, 0, [3, 0, 0, 0]); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b]
        }), Some(Box::new(|p, block, _| {
            if block % 25 == 5 {
                p.graph.set_live_gain(3, (0.2 + 0.03 * f64::from(block % 17)) as f32, block % 50 != 5);
            }
        }))),
        case("NaN through the output guard", vec![false, true], Box::new(|p| {
            let (n, a, b) = (p.add("org.kick.test.nan"), p.add(FX), p.add(FX));
            p.notes(n);
            p.wire(n, a); p.wire(a, b); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            let i = p.add(INST);
            p.notes(i);
            p.audio(i, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b]
        }), None),
        case("audio from outside splits the group", vec![false, false, true], Box::new(|p| {
            let (i, a, b, c) = (p.add(INST), p.add(FX), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.gain(GRAPH_INPUT, b, 0.5); p.wire(b, c); p.audio(c, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b, c]
        }), None),
        case("notes from the input into a member", vec![false, true], Box::new(|p| {
            let (i, a, b) = (p.add(INST), p.add(FX), p.add(FX));
            p.notes(i);
            p.notes(b);
            p.wire(i, a); p.wire(a, b); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b]
        }), None),
        case("a part switched off and on (draining notes)", vec![true, false], Box::new(|p| {
            let (i, a, b) = (p.add(INST), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![b, i]
        }), Some(Box::new(|p, block, n| {
            if block == 50 || block == 580 {
                p.graph.set_draining(GRAPH_INPUT, n[1], block == 50);
                p.commit(false);
            }
        }))),
        case("a node retiring", vec![false, true], Box::new(|p| {
            let (i, a, b) = (p.add(INST), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b]
        }), Some(Box::new(|p, block, n| {
            if block == 90 {
                p.graph.set_retiring(n[1], true);
                p.commit(false);
            }
        }))),
        case("a played change ramping a gain inside a group", vec![false, true], Box::new(|p| {
            let (i, a, b) = (p.add(INST), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.gain(a, b, 0.9); p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b]
        }), Some(Box::new(move |p, block, n| {
            if block == 60 || block == 600 {
                p.graph.disconnect_nodes(n[0], n[1]);
                p.gain(n[0], n[1], if block == 60 { 0.4 } else { 0.7 });
                p.commit(true);
            }
            if block == 600 {
                assert!(!p.graph.grouped(n[1]), "ramped: the node the ramp reaches is mixed by the engine, not grouped");
            }
            if block == 640 {
                p.commit(false);
                assert_eq!(p.graph.grouped(n[1]), groups(), "ramped: the next plan groups again");
            }
        }))),
        // A played change on a grouped chain: a gain ramping into the last effect, then the middle one taken out of the path. Only the
        // node the ramps reach leaves the group for the ramp; every plugin stays in its process.
        case("a played change on a grouped chain", vec![false, true, true], Box::new(|p| {
            let (i, a, b, c) = (p.add(INST), p.add(FX), p.add(FX), p.add(FX));
            p.notes(i);
            p.wire(i, a); p.wire(a, b); p.gain(b, c, 0.9); p.audio(c, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
            vec![a, b, c]
        }), Some(Box::new(move |p, block, n| {
            if block == 0 {
                *lanes.lock().unwrap() = n.iter().map(|&x| p.graph.node(x).unwrap().host.lane() as usize).collect();
            }
            if block == 60 {
                p.graph.disconnect_nodes(n[1], n[2]);
                p.gain(n[1], n[2], 0.4);
                p.commit(true);
            }
            if block == 61 {
                assert!(p.graph.grouped(n[1]) == groups() && !p.graph.grouped(n[2]), "chain, ramped: the rest keeps its group, the node ramped into is the engine's");
            }
            if block == 300 {
                p.graph.disconnect_nodes(n[1], n[2]);
                p.wire(n[0], n[2]);
                p.commit(true);
            }
            if block == 301 {
                assert!(p.graph.grouped(n[1]) == groups() && !p.graph.grouped(n[2]), "chain, a plugin taken out: still only the node ramped into leaves its group");
            }
            if block == 400 {
                p.commit(false);
                assert_eq!(p.graph.grouped(n[2]), groups(), "chain: the next plan groups it again");
            }
            if block == 401 {
                for (k, &x) in n.iter().enumerate() {
                    assert_eq!(p.graph.node(x).unwrap().host.lane() as usize, lanes.lock().unwrap()[k], "chain: every plugin in the process it was in");
                }
            }
        }))),
    ]
}

#[test]
fn every_routing_case_renders_as_with_groups_off() -> Res {
    let Some([worker, normal]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("plugin-groups-graph")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("200000")); // unpaced and compared sample for sample: no block given up on a loaded machine
    for c in &cases() {
        compare(&worker, &normal, c);
    }
    place("", 0);
    Ok(())
}

/// A publisher on the own-host list (compute.ownHost "org.kick.test.*"): each of its plugins a worker of its own, so no group.
#[test]
fn a_publisher_on_the_own_host_list_gets_a_worker_for_each_plugin() -> Res {
    let Some([worker, normal]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("plugin-groups-trusted")?;
    place_in(&worker, 1, &["org.kick.test.*"]);
    let mut p = Player::new(&normal);
    let (inst, a, b) = (p.add(INST), p.add(FX), p.add(FX));
    p.notes(inst);
    p.wire(inst, a);
    p.wire(a, b);
    p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
    p.commit(false);
    let pooled = plugin_hosts().iter().any(|h| h.pooled && !h.plugins.is_empty());
    assert!(!p.graph.grouped(b) && !pooled, "own host by publisher: every plugin of org.kick.test.* a worker of its own, none grouped");
    place("", 0);
    Ok(())
}

/// A host killed while a group plays: the group comes back in its host, grouped, and sounds again.
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
#[allow(unsafe_code)] // kill(2) of the host
fn a_killed_host_brings_its_group_back_grouped() -> Res {
    let Some([worker, normal]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("plugin-groups-crash")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("200000")); // the pool keeps this host, with the allowance it was made with, for the tests that compare samples
    place_in(&worker, 1, &[]);
    fixture_env("OSCAIRN_WORKER_GROUPS", None);
    let mut p = Player::new(&normal);
    let (inst, a, b) = (p.add(INST), p.add(FX), p.add(FX));
    p.notes(inst);
    p.wire(inst, a);
    p.wire(a, b);
    p.audio(b, GRAPH_OUTPUT, 1.0, 0, [0; 4]);
    p.commit(false);
    assert!(!p.graph.grouped(a) && p.graph.grouped(b), "crash: the chain is grouped (the instrument renders through the graph's prepared instances, so the first effect heads it)");
    let mut next = Instant::now();
    let sounding = |p: &Player| p.buffer[..2 * FRAMES].iter().fold(0f32, |m, x| m.max(x.abs())) > 0.01;
    let (mut before, mut silent, mut back, mut killed) = (false, false, false, 0i64);
    let mut block = 0u32;
    while block < 1500 && !back {
        next += PERIOD;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        // A note struck again every 100 blocks: a restart replays controllers, not the notes held.
        let events = if block.is_multiple_of(100) {
            vec![Event::note(true, 60, 0.8, 5, 0, 0)]
        } else if block % 100 == 99 {
            vec![Event::note(false, 60, 0.0, 7, 0, 0)]
        } else {
            Vec::new()
        };
        p.play(block + 1000, &events);
        if block == 200 {
            before = sounding(&p);
            if let Some(h) = plugin_hosts().iter().find(|h| h.pooled && h.pid > 0 && !h.plugins.is_empty()) {
                killed = h.pid;
                // SAFETY: the pid of a host process of ours.
                unsafe { libc::kill(killed as libc::pid_t, libc::SIGKILL) };
            }
        }
        if block > 200 && block % 100 > 5 && block % 100 < 95 && !sounding(&p) {
            silent = true;
        }
        if block > 200 && silent && sounding(&p) {
            back = true;
        }
        block += 1;
    }
    assert!(before && killed > 0, "crash: the group sounded and its host was killed");
    assert!(back, "crash: the group came back after its host restarted (its held note's controllers replayed, the note itself not)");
    assert!(p.graph.grouped(b), "crash: still grouped after the restart");
    place("", 0);
    Ok(())
}

// ---- With the Basic Synth: under each placement policy (plugin, chain, pool 3, pool 1) ----

use oscairn_clap_sys::oscairn_sound_parameter_t as SoundValue;
use oscairn_engine_core::context::{Engine, SoundContext};
use oscairn_engine_core::graph::Zone;
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::{placement_groups, PlacementGroup, PlacementScope};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Policy {
    Plugin,
    Chain,
    Pool,
    Pool1,
}
impl Policy {
    fn name(self) -> &'static str {
        match self {
            Policy::Plugin => "plugin",
            Policy::Chain => "chain",
            Policy::Pool => "pool 3",
            Policy::Pool1 => "pool 1",
        }
    }
}
fn place_policy(worker: &str, p: Policy, own: &[&str]) {
    let mut q = oscairn_engine_core::placement_policy();
    q.worker = worker.into();
    q.hosts = match p {
        Policy::Pool => 3,
        Policy::Pool1 => 1,
        _ => 0,
    };
    q.chain = p == Policy::Chain;
    q.own_host = own.iter().map(|s| (*s).to_owned()).collect();
    set_placement_policy(q);
}

const PORTS: u32 = 6; // the master, then a tap of each part's chain
struct Wide {
    graph: Graph,
    audio: GraphAudio,
    buffer: Vec<f32>,
    input: Vec<f32>,
    groups: BTreeMap<String, PlacementGroup>,
    nodes: BTreeMap<String, u32>,
    normal: String,
    paced: bool,
}
impl Wide {
    fn new(normal: &str) -> Wide {
        let outputs = (0..PORTS).map(|id| Port { id, channels: 2 }).collect();
        let (graph, audio) = Graph::with_layout(RATE, FRAMES as u32, vec![Port { id: 0, channels: 2 }], outputs).map_err(|r| r.0).unwrap();
        Wide { graph, audio, buffer: vec![0.0; 2 * PORTS as usize * FRAMES], input: vec![0.0; 2 * FRAMES], groups: BTreeMap::new(), nodes: BTreeMap::new(), normal: normal.into(), paced: false }
    }
    /// Groups from the shape's wires, as a Performance's nodes take them from a document.
    fn plan(&mut self, names: &[&str], audio: &[(&str, &str)]) {
        static LOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n: Vec<String> = names.iter().map(|s| (*s).to_owned()).collect();
        let a: Vec<(String, String)> = audio.iter().map(|(x, y)| ((*x).to_owned(), (*y).to_owned())).collect();
        self.groups = placement_groups(&n, &a, &format!("test-{}/", LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1));
    }
    fn add(&mut self, n: &str, id: &str) -> u32 {
        let _scope = PlacementScope::new(self.groups[n].clone());
        let node = self.graph.add(&self.normal, id).unwrap();
        self.nodes.insert(n.to_owned(), node);
        node
    }
    fn port_of(&self, n: u32, input: bool) -> u32 {
        self.graph.node(n).unwrap().host.ports(input, |ps| ps.first().map_or(0, |p| p.id))
    }
    fn wire(&mut self, from: &str, to: &str, l: f64, r: f64) {
        let (f, t) = (self.nodes[from], self.nodes[to]);
        let (fp, tp) = (self.port_of(f, false), self.port_of(t, true));
        for (c, gain) in [(0, l), (1, r)] {
            self.graph.connect_audio(&Connection { from: (f, fp, c), to: (t, tp, c), channels: 1, gain, live: [0; 4] }).map_err(|r| r.0).unwrap();
        }
    }
    fn feed_port(&mut self, from: &str, port: u32) {
        let f = self.nodes[from];
        let fp = self.port_of(f, false);
        self.graph.connect_audio(&Connection { from: (f, fp, 0), to: (GRAPH_OUTPUT, port, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
    }
    fn feed(&mut self, from: &str) {
        let n = self.nodes[from];
        self.graph.connect_notes(GRAPH_INPUT, n, &[]).map_err(|r| r.0).unwrap();
    }
    fn host(&self, n: &str) -> Arc<Host> {
        self.graph.node(self.nodes[n]).unwrap().host.clone()
    }
    fn play(&mut self, block: u32, events: &[Event]) {
        for i in 0..FRAMES {
            let v = (0.2 * (0.013 * f64::from(block * FRAMES as u32 + i as u32)).sin()) as f32;
            self.input[i] = v;
            self.input[FRAMES + i] = v;
        }
        let (base, ins) = (self.buffer.as_mut_ptr(), [self.input.as_ptr(), self.input[FRAMES..].as_ptr()]);
        let outs: Vec<*mut f32> = (0..2 * PORTS as usize).map(|c| base.wrapping_add(c * FRAMES)).collect();
        self.audio.begin_block();
        // Paced: as a device's callback runs it, its deadline set (the engine's reserve kept), so a dead worker costs a block.
        self.audio.set_callback_deadline(if self.paced { steady_now() + (PERIOD.as_nanos() as f64 * 0.85) as i64 } else { 0 });
        self.audio.process_with_listener(&ins, &outs, FRAMES as u32, None, events, None, None);
        self.audio.set_callback_deadline(0);
        self.graph.service();
    }
    fn peak(&self, port: u32) -> f32 {
        self.buffer[2 * port as usize * FRAMES..][..2 * FRAMES].iter().fold(0f32, |m, x| m.max(x.abs()))
    }
}

/// Sick tines: one shared Basic Synth playing five parts (sound contexts on buses 0 to 4), each part a serial chain of four effects,
/// all five into one Master EQ with the part's level and pan and two sends tapped after the last insert.
struct Tines {
    instrument: i64,
}
fn chain_of(p: usize) -> Vec<String> {
    ["chorus", "rotary", "eq3", "eq2"].iter().map(|e| format!("p{p}{e}")).collect()
}
impl Tines {
    fn build(&mut self, w: &mut Wide, synth: &str) {
        let mut names = vec!["fm".to_owned()];
        let mut audio: Vec<(String, String)> = Vec::new();
        for p in 0..5 {
            names.push(format!("fm{p}"));
            let c = chain_of(p);
            names.extend(c.iter().cloned());
            audio.push((format!("fm{p}"), c[0].clone()));
            for k in 0..3 {
                audio.push((c[k].clone(), c[k + 1].clone()));
            }
            audio.push((c[3].clone(), "master".to_owned()));
        }
        names.push("master".to_owned());
        let (n, a): (Vec<&str>, Vec<(&str, &str)>) = (names.iter().map(String::as_str).collect(), audio.iter().map(|(x, y)| (x.as_str(), y.as_str())).collect());
        w.plan(&n, &a);
        let host = {
            let _scope = PlacementScope::new(w.groups["fm0"].clone());
            Arc::new(Host::wrap(Plugin::load(synth, "", RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message).unwrap(), RATE, FRAMES as u32))
        };
        let engine = Engine::new(host.clone(), SoundContext::bus_parameter(&host).expect("the Basic Synth has an output bus parameter"));
        host.set_active_outputs(0b11111);
        self.instrument = host.workers().first().map_or(0, |x| x.worker_pid());
        for p in 0..5usize {
            // Each part its own sound (its Output bus is the sound's), as a Session prepares them.
            let sustain = if cfg!(target_arch = "aarch64") { 0.1f64.mul_add(p as f64, 0.3) } else { 0.3 + 0.1 * p as f64 }; // as the C++ compilers rounded it: to the recorded vectors' bit
            let values = [SoundValue { id: 1, value: sustain }, SoundValue { id: 4, value: 1.0 }, SoundValue { id: 5, value: (3 + p) as f64 }];
            let sound = host.prepare_sound(&format!("Part {p}"), &values, "", "", "", "", "").map_err(|f| f.message).unwrap();
            let context = SoundContext::new(engine.clone(), p as u16, p as u32, Some(sound), false).unwrap();
            let node = w.graph.add_host(Arc::new(Host::Context(context))).unwrap();
            w.nodes.insert(format!("fm{p}"), node);
            let zone = Zone::new([(p * 24) as u8, (p * 24 + 23) as u8], [0.0, 1.0], 0xFFFF, 0, 1.0, 0.0);
            w.graph.connect_notes(GRAPH_INPUT, node, &[zone]).map_err(|r| r.0).unwrap();
            for e in chain_of(p) {
                w.add(&e, FX);
            }
        }
        w.add("master", FX);
        for p in 0..5usize {
            let c = chain_of(p);
            w.wire(&format!("fm{p}"), &c[0], 1.0, 1.0);
            for k in 0..3 {
                w.wire(&c[k], &c[k + 1], 1.0, 1.0);
            }
            let level = if p == 0 { 0.62 } else { 0.88 };
            let send = ((if p == 4 { 0.081 } else { 0.462 }) + 0.323) * level; // the sends at send x part level
            let (left, right) = if p == 0 { (level, level) } else if p % 2 == 1 { (level, 0.0) } else { (0.0, level) }; // pan 0, -1, +1
            w.wire(&c[3], "master", left + send, right + send);
            w.feed_port(&c[3], p as u32 + 1);
        }
        w.feed_port("master", 0);
    }
}
fn keys(block: u32) -> Vec<Event> {
    let mut e = Vec::new();
    if block.is_multiple_of(60) {
        e.extend((0..5).map(|p| Event::note(true, (p * 24 + 12) as i16, 0.8, 0, 0, 0)));
    }
    if block % 60 == 45 {
        e.extend((0..5).map(|p| Event::note(false, (p * 24 + 12) as i16, 0.0, 0, 0, 0)));
    }
    e
}
/// Two instruments, each through two inserts, sending to one effect bus of two effects.
fn two_on_a_bus(w: &mut Wide, _: &str) {
    w.plan(&["i1", "a1", "b1", "i2", "a2", "b2", "bus1", "bus2"], &[("i1", "a1"), ("a1", "b1"), ("i2", "a2"), ("a2", "b2"), ("b1", "bus1"), ("b2", "bus1"), ("bus1", "bus2")]);
    for n in ["i1", "i2"] {
        w.add(n, INST);
        w.feed(n);
    }
    for n in ["a1", "b1", "a2", "b2", "bus1", "bus2"] {
        w.add(n, FX);
    }
    w.wire("i1", "a1", 1.0, 1.0);
    w.wire("a1", "b1", 1.0, 1.0);
    w.wire("i2", "a2", 0.7, 0.7);
    w.wire("a2", "b2", 1.0, 1.0);
    w.wire("b1", "bus1", 0.3, 0.3);
    w.wire("b2", "bus1", 0.5, 0.5);
    w.wire("bus1", "bus2", 1.0, 1.0);
    w.feed_port("b1", 1);
    w.feed_port("b2", 2);
    w.feed_port("bus2", 0);
}
/// The bench's 22: an effect in the instrument's place fed by the input, five parts of three inserts, five sends every part feeds, a master.
fn twenty_two(w: &mut Wide, _: &str) {
    let mut names = vec!["inst".to_owned()];
    let mut audio: Vec<(String, String)> = Vec::new();
    for p in 0..5 {
        for k in 0..3 {
            let n = format!("p{p}-{k}");
            names.push(n.clone());
            audio.push((if k > 0 { format!("p{p}-{}", k - 1) } else { "inst".to_owned() }, n));
        }
    }
    for s in 0..5 {
        names.push(format!("s{s}"));
        for p in 0..5 {
            audio.push((format!("p{p}-2"), format!("s{s}")));
        }
    }
    names.push("master".to_owned());
    for p in 0..5 {
        audio.push((format!("p{p}-2"), "master".to_owned()));
    }
    for s in 0..5 {
        audio.push((format!("s{s}"), "master".to_owned()));
    }
    let (n, a): (Vec<&str>, Vec<(&str, &str)>) = (names.iter().map(String::as_str).collect(), audio.iter().map(|(x, y)| (x.as_str(), y.as_str())).collect());
    w.plan(&n, &a);
    for n in &names {
        w.add(n, FX);
    }
    let inst = w.nodes["inst"];
    let ip = w.port_of(inst, true);
    w.graph.connect_audio(&Connection { from: (GRAPH_INPUT, 0, 0), to: (inst, ip, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
    for (a, b) in &audio {
        let send = b.starts_with('s') && a.starts_with('p');
        w.wire(a, b, if send { 0.2 } else { 1.0 }, if send { 0.2 } else { 0.9 });
    }
    w.feed_port("master", 0);
}
fn nothing(_: u32) -> Vec<Event> {
    Vec::new()
}

struct Placed {
    audio: Vec<f32>,
    lanes: BTreeMap<String, usize>,
    grouped: BTreeMap<String, bool>,
    processes: usize,
}
fn run(worker: &str, normal: &str, synth: &str, policy: Policy, build: &dyn Fn(&mut Wide, &str), events: &dyn Fn(u32) -> Vec<Event>, own: &[&str]) -> Placed {
    place_policy(worker, policy, own);
    let mut w = Wide::new(normal);
    build(&mut w, synth);
    w.graph.commit(false).map_err(|r| r.0).unwrap();
    let mut r = Placed { audio: Vec::new(), lanes: BTreeMap::new(), grouped: BTreeMap::new(), processes: 0 };
    for (n, &id) in &w.nodes {
        r.lanes.insert(n.clone(), w.graph.node(id).unwrap().host.lane() as usize);
        r.grouped.insert(n.clone(), w.graph.grouped(id));
    }
    r.processes = r.lanes.values().collect::<BTreeSet<_>>().len();
    for b in 0..500 {
        w.play(b, &events(b));
        r.audio.extend_from_slice(&w.buffer);
    }
    r
}
fn together(r: &Placed, names: &[&str]) -> bool {
    names.iter().all(|n| r.lanes[*n] == r.lanes[names[0]])
}
fn same_bits(a: &[f32], b: &[f32]) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| x.to_bits() != y.to_bits()).or(if a.len() == b.len() { None } else { Some(a.len().min(b.len())) })
}
fn count_grouped(r: &Placed) -> usize {
    r.grouped.values().filter(|g| **g).count()
}

#[test]
fn every_policy_renders_as_a_worker_for_each_plugin_and_places_by_its_rule() -> Res {
    let Some([worker, normal, synth]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("plugin-groups-policies")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("200000"));
    type Build = Box<dyn Fn(&mut Wide, &str)>;
    type Events = Box<dyn Fn(u32) -> Vec<Event>>;
    let tines_build: Build = Box::new(|w, s| Tines { instrument: 0 }.build(w, s));
    let shapes: Vec<(&str, Build, Events, usize)> = vec![
        ("Sick tines", tines_build, Box::new(keys), 4), // its five sound contexts one instance
        ("two instruments sharing an effect bus", Box::new(two_on_a_bus), Box::new(notes), 0),
        ("the 22-plugin shape", Box::new(twenty_two), Box::new(nothing), 0),
    ];
    for (name, build, events, shared) in &shapes {
        let reference = run(&worker, &normal, &synth, Policy::Plugin, build, events, &[]);
        assert_eq!(reference.processes, reference.lanes.len() - shared, "{name}, plugin: a process each (a shared instance one)");
        assert!(!reference.grouped.values().any(|g| *g), "{name}, plugin: no group");
        for policy in [Policy::Chain, Policy::Pool, Policy::Pool1] {
            let r = run(&worker, &normal, &synth, policy, build, events, &[]);
            let at = same_bits(&r.audio, &reference.audio);
            assert!(at.is_none(), "{name}, {}: sample for sample as plugin (first differs at block {:?})", policy.name(), at.map(|a| a / (2 * PORTS as usize * FRAMES)));
            let loud = r.audio.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!(loud > 0.001, "{name}, {}: it sounds ({loud})", policy.name());
            eprintln!("{name}, {}: {} processes, {} of {} nodes in their sources' round trip", policy.name(), r.processes, count_grouped(&r), r.grouped.len());
        }
    }
    // What shares a process and a round trip.
    let tines_under = |p: Policy| run(&worker, &normal, &synth, p, &|w, s| Tines { instrument: 0 }.build(w, s), &keys, &[]);
    let (chain, pool) = (tines_under(Policy::Chain), tines_under(Policy::Pool));
    let (mut chains, mut round) = (true, true);
    for p in 0..5 {
        let c = chain_of(p);
        let names: Vec<&str> = c.iter().map(String::as_str).collect();
        chains = chains && together(&chain, &names) && chain.lanes[&c[0]] != chain.lanes["fm0"] && chain.lanes[&c[0]] != chain.lanes["master"] && (p == 0 || chain.lanes[&c[0]] != chain.lanes[&chain_of(p - 1)[0]]);
        round = round && !chain.grouped[&c[0]] && chain.grouped[&c[1]] && chain.grouped[&c[2]] && chain.grouped[&c[3]];
        assert!(together(&pool, &names) && pool.lanes[&c[0]] != pool.lanes["fm0"], "Sick tines, pool 3: part {p}'s chain in one host, apart from the instrument's");
    }
    assert!(chains && chain.processes == 7, "Sick tines, chain: the instrument alone, each chain a process of its own, the master its own: 7 processes, {}", chain.processes);
    assert!(round && !chain.grouped["master"], "Sick tines, chain: each chain one round trip from its first insert; the master its own (five groups feed it)");
    assert_eq!(pool.processes, 3, "Sick tines, pool 3: three hosts");
    // pool 1: one process for everything, the whole graph one round trip after the shared instance's.
    let one = tines_under(Policy::Pool1);
    assert!(one.processes == 1 && count_grouped(&one) == 21, "Sick tines, pool 1: one process; every effect in the shared instance's round trip: {}", one.processes);
    let all = run(&worker, &normal, &synth, Policy::Pool1, &twenty_two, &nothing, &[]);
    assert!(all.processes == 1 && count_grouped(&all) == 21, "22-plugin shape, pool 1: one process, one round trip");
    // The own-host list wins over pool 1: the listed instruments each a worker of their own, the rest one process.
    let listed = run(&worker, &normal, &synth, Policy::Pool1, &two_on_a_bus, &notes, &[INST]);
    let reference = run(&worker, &normal, &synth, Policy::Plugin, &two_on_a_bus, &notes, &[]);
    assert!(
        listed.processes == 3
            && listed.lanes["i1"] != listed.lanes["a1"]
            && listed.lanes["i2"] != listed.lanes["i1"]
            && together(&listed, &["a1", "b1", "a2", "b2", "bus1", "bus2"])
            && same_bits(&listed.audio, &reference.audio).is_none(),
        "two on a bus, pool 1 with the instruments on the own-host list: they apart, everything else one process, as plugin sounds: {}",
        listed.processes
    );
    place_policy(&worker, Policy::Chain, &[]);
    let mut w2 = Wide::new(&normal);
    two_on_a_bus(&mut w2, "");
    w2.graph.commit(false).map_err(|r| r.0).unwrap();
    let lane = |w: &Wide, n: &str| w.host(n).lane() as usize;
    let grouped = |w: &Wide, n: &str| w.graph.grouped(w.nodes[n]);
    assert!(
        lane(&w2, "a1") == lane(&w2, "b1")
            && lane(&w2, "a2") == lane(&w2, "b2")
            && lane(&w2, "a1") != lane(&w2, "a2")
            && lane(&w2, "bus1") == lane(&w2, "bus2")
            && lane(&w2, "bus1") != lane(&w2, "a1")
            && lane(&w2, "bus1") != lane(&w2, "a2")
            && grouped(&w2, "b1")
            && grouped(&w2, "b2")
            && grouped(&w2, "bus2")
            && !grouped(&w2, "bus1"),
        "two on a bus, chain: each part's inserts one process and round trip, the bus its own, entered from both parts"
    );
    // Two buses nothing feeds (ST Final's part 6: its sends at 0, left out of the plan; the document's wires still place them with the
    // part's inserts): in their round trip, not a wave of their own (a second wake of the worker each block).
    place_policy(&worker, Policy::Chain, &[]);
    let mut w3 = Wide::new(&normal);
    w3.plan(&["i", "a", "b", "bus1", "bus2"], &[("i", "a"), ("a", "b"), ("b", "bus1"), ("b", "bus2")]);
    w3.add("i", INST);
    w3.feed("i");
    for n in ["a", "b", "bus1", "bus2"] {
        w3.add(n, FX);
    }
    w3.wire("i", "a", 1.0, 1.0);
    w3.wire("a", "b", 1.0, 1.0);
    w3.feed_port("b", 1);
    w3.feed_port("bus1", 0);
    w3.feed_port("bus2", 2);
    w3.graph.commit(false).map_err(|r| r.0).unwrap();
    assert!(
        lane(&w3, "bus1") == lane(&w3, "a") && lane(&w3, "bus2") == lane(&w3, "a") && grouped(&w3, "b") && grouped(&w3, "bus1") && grouped(&w3, "bus2"),
        "buses nothing feeds, chain: in their part's inserts' process and round trip"
    );
    for b in 0..50 {
        w3.play(b, &notes(b));
    }
    place("", 0);
    Ok(())
}

/// chain: one part's chain process killed mid-play: only that part goes silent, and it comes back, every plugin of the chain with its
/// state (each insert's own gain, so a plugin restored at its defaults sounds louder). Relaxed (a CI runner), a part's own plugins and
/// the shared instrument miss blocks of their own, before the kill as after it: there a silent block on another part counts against the
/// kill only if no plugin on that part's path missed its deadline from the block before to the one after, and part 3's loudness is
/// compared only if no plugin on its path missed one around the blocks compared, and the instrument missed none from the strike before
/// a compared one on. Off CI every silent block counts, and the loudness is always compared.
/// stall: the instrument's worker stopped for two blocks as part 3 comes back, as a busy runner stops it: relaxed, and the loudness
/// must not be compared.
#[allow(unsafe_code)] // kill(2) of a worker, SIGSTOP and SIGCONT of the instrument's
#[allow(clippy::too_many_lines)]
fn kill_one_chain(worker: &str, normal: &str, synth: &str, policy: Policy, stall: bool) {
    place_policy(worker, policy, &[]);
    let mut tines = Tines { instrument: 0 };
    let mut w = Wide::new(normal);
    w.paced = true;
    tines.build(&mut w, synth);
    let chain = chain_of(2);
    for (k, c) in chain.iter().enumerate() {
        w.host(c).set_parameter(7, 0.9 - 0.1 * k as f64);
    }
    w.graph.commit(false).map_err(|r| r.0).unwrap();
    let pid = w.host("p2chorus").workers().first().map_or(0, |x| x.worker_pid());
    let relaxed = stall || relaxed();
    let name = policy.name();
    let missed_by = |h: &Arc<Host>| h.worker_statistics().deadlineMisses;
    // The deadlines missed so far on part p's path: the shared instrument (its instance, and the part's sound context on it) and the part's four inserts.
    let path = |w: &Wide, p: usize| {
        let mut n = missed_by(&w.host("fm0")) + if p > 0 { missed_by(&w.host(&format!("fm{p}"))) } else { 0 };
        for c in chain_of(p) {
            n += missed_by(&w.host(&c));
        }
        n
    };
    let instrument = (w.host("fm0"), w.host("fm2"));
    let instrument_misses = |i: &(Arc<Host>, Arc<Host>)| missed_by(&i.0) + missed_by(&i.1);
    let mut missed: Vec<[bool; 5]> = Vec::new(); // per block, per part: a plugin on its path missed its deadline in it
    let mut skipped: Vec<bool> = Vec::new(); // per block: the instrument missed its deadline on part 3 in it
    let mut skips = instrument_misses(&instrument);
    let mut silences: Vec<(u32, u32)> = Vec::new(); // another part's held blocks heard silent after the kill: block, port
    let mut was = [0u64; 5];
    for (p, v) in was.iter_mut().enumerate() {
        *v = path(&w, p);
    }
    let (mut silent, mut back, mut silent_at) = (false, false, 0u32);
    let (mut before, mut after) = (0f32, 0f32); // part 3's loudest held block before the kill, and in the first whole stretch after it came back
    let mut compared: Vec<u32> = Vec::new();
    let mut again = u32::MAX;
    let mut stalled: Option<std::thread::JoinHandle<()>> = None;
    realtime(PERIOD);
    let mut next = Instant::now();
    let mut b = 0u32;
    while b < 2000 && !(back && b == again.wrapping_add(90)) {
        next += PERIOD;
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let mut e = Vec::new(); // struck again every 100 blocks: a restart replays controllers, not notes
        if b.is_multiple_of(100) {
            e.extend((0..5).map(|p| Event::note(true, (p * 24 + 12) as i16, 0.8, 0, 0, 0)));
        }
        if b % 100 == 98 {
            e.extend((0..5).map(|p| Event::note(false, (p * 24 + 12) as i16, 0.0, 0, 0, 0)));
        }
        w.play(b, &e);
        let mut row = [false; 5];
        for (p, v) in row.iter_mut().enumerate() {
            let n = path(&w, p);
            *v = n != was[p];
            was[p] = n;
        }
        missed.push(row);
        let n = instrument_misses(&instrument);
        skipped.push(n != skips);
        skips = n;
        if b == 350 && pid > 0 {
            // SAFETY: the pid of a worker process of ours.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        let held = b % 100 > 10 && b % 100 < 90;
        if b > 350 && held {
            for port in [1u32, 2, 4, 5] {
                if w.peak(port) < 1e-6 {
                    silences.push((b, port));
                }
            }
        }
        if b > 350 && held && w.peak(3) < 1e-6 && !silent {
            silent = true;
            silent_at = b;
        }
        if b > 350 && silent && held && w.peak(3) > 1e-4 && !back {
            back = true;
            again = (b / 100 + 1) * 100;
            // Held until a block is seen missed, not for a fixed 6 ms: a machine that pauses the paced blocks as long as it pauses the
            // instrument meets no stall at all (issue 350).
            if stall && tines.instrument > 0 {
                let (inst, hosts) = (tines.instrument as libc::pid_t, instrument.clone());
                stalled = Some(std::thread::spawn(move || {
                    let was = missed_by(&hosts.0) + missed_by(&hosts.1);
                    // SAFETY: the pid of the instrument's worker, ours.
                    unsafe { libc::kill(inst, libc::SIGSTOP) };
                    let until = Instant::now() + Duration::from_secs(1);
                    while missed_by(&hosts.0) + missed_by(&hosts.1) == was && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    // SAFETY: as above.
                    unsafe { libc::kill(inst, libc::SIGCONT) };
                }));
            }
        }
        if b < 300 && held {
            before = before.max(w.peak(3));
            compared.push(b);
        }
        if b >= again && held {
            after = after.max(w.peak(3));
            compared.push(b);
        }
        b += 1;
    }
    if let Some(t) = stalled {
        t.join().unwrap();
    }
    // A miss is counted in the block it happened in, or as its answer is collected in the next.
    let near = |b: u32, p: usize| (b.saturating_sub(1)..=b + 1).any(|x| missed.get(x as usize).is_some_and(|m| m[p]));
    let (mut quiet, mut excused) = (String::new(), 0u32);
    for &(b, port) in &silences {
        if relaxed && near(b, port as usize - 1) {
            excused += 1; // its own plugins', not the kill's
        } else if quiet.is_empty() {
            quiet = format!("port {port} at block {b}");
        }
    }
    if excused > 0 {
        eprintln!("{name} kill: {excused} silent blocks on the other parts in which a plugin on their path missed its deadline: the machine's, not counted");
    }
    // The instrument missed a block from the strike before a compared one on.
    let shifted = skipped.iter().enumerate().any(|(b, s)| *s && (b < 300 || (back && b as u32 + 100 >= again)));
    let comparable = !relaxed || (!shifted && !compared.iter().any(|&b| near(b, 2)));
    assert!(pid > 0 && silent, "{name} kill: part 3's chain process killed, and part 3 went silent");
    assert!(back, "{name} kill: part 3 came back (silent from block {silent_at}; {})", w.host("p2chorus").failure());
    assert!(quiet.is_empty(), "{name} kill: the other four parts never went silent ({quiet})");
    let restored = chain.iter().enumerate().all(|(k, c)| (w.host(c).parameter_value(7) - (0.9 - 0.1 * k as f64)).abs() < 1e-6);
    assert!(restored && w.host("p2chorus").worker_statistics().restarts > 0, "{name} kill: every plugin of part 3's chain restarted with its own gain");
    if stall {
        assert!(shifted, "{name} kill, the instrument stalled as part 3 came back: its missed blocks seen, part 3's loudness not compared");
    }
    if comparable {
        assert!((after - before).abs() <= 0.02 * before, "{name} kill: part 3 as loud as before the kill, its chain's state restored ({before} before, {after} after)");
    } else {
        eprintln!("{name} kill: part 3's loudness not compared");
    }
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn killing_one_chains_process_silences_only_that_part_and_it_comes_back() -> Res {
    let Some([worker, normal, synth]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("plugin-groups-kill")?;
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("200000"));
    kill_one_chain(&worker, &normal, &synth, Policy::Chain, false);
    kill_one_chain(&worker, &normal, &synth, Policy::Chain, true);
    if std::env::var("KILL_PLUGIN").is_ok() {
        kill_one_chain(&worker, &normal, &synth, Policy::Plugin, false);
    }
    place("", 0);
    Ok(())
}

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
        if block % 40 == 0 {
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
    Take { audio, events: std::mem::take(&mut p.log.0), grouped }
}

fn compare(worker: &str, normal: &str, c: &Case) {
    let (grouped, apart, own) = (take(worker, normal, c, 1, true), take(worker, normal, c, 1, false), take(worker, normal, c, 0, true));
    assert_eq!(grouped.grouped, c.expected, "{}: the nodes grouped as the rule says", c.name);
    assert!(!apart.grouped.iter().any(|g| *g) && !own.grouped.iter().any(|g| *g), "{}: none grouped with groups off or a worker each", c.name);
    for (other, what) in [(&apart, "with groups off"), (&own, "with a worker per plugin")] {
        let at = grouped.audio.iter().zip(&other.audio).position(|(a, b)| a.to_bits() != b.to_bits());
        assert!(at.is_none() && grouped.audio.len() == other.audio.len(), "{}: sample for sample as {what} (first differs at block {:?})", c.name, at.map(|a| a / (4 * FRAMES)));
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
        let events = if block % 100 == 0 {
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

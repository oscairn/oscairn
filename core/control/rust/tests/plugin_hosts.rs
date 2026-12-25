// SPDX-License-Identifier: AGPL-3.0-or-later
//! plugin_hosts.cpp on the Rust engine's Graph (RFC 0045): plugins of any kind share a fixed pool of worker processes, placed by
//! measured cost; every node renders exactly as in the engine; killing a host while it plays leaves the other host playing without a
//! missed block and brings the dead host's instances back; a plugin that crashes a shared host gets a worker of its own and the
//! others come back in the host; loading and unloading instances in a running host leaves the instance playing there alone; a plugin
//! too slow for its host is silenced, and the host, making progress, never restarted; a host failing again and again for no plugin known (memory)
//! splits into workers of their own rather than silencing them all.
//! The cases share the process's pool of hosts and are written to follow one another, as in the C++ test, so they are one test.
//! Timed: run alone by control-rust-timing; where CI says so, only the states are claimed.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::{Connection, Graph, GraphAudio, Port, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::{plugin_hosts, set_placement_policy, set_plugin_cost, Event, PluginHostInfo};
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const PERIOD: Duration = Duration::from_nanos((FRAMES as u64 * 1_000_000_000) / 48000);

struct Fixtures {
    normal: String,
    note_crash: String,
    slow: String,
    leak: String,
    voices: String,
    timing: bool,
}

/// `hosts` plugin hosts (none: the engine), each held to `memory`; one not yet used also gives hosts of their own, apart from the earlier cases'.
fn place_in(worker: &str, hosts: u32, memory: u64) {
    let mut policy = oscairn_engine_core::placement_policy();
    policy.worker = if hosts > 0 { worker.into() } else { String::new() };
    policy.hosts = hosts;
    policy.memory_limit = memory;
    policy.chain = false;
    set_placement_policy(policy);
}
const FOUR_GIB: u64 = 4 << 30;

fn pooled() -> Vec<PluginHostInfo> {
    plugin_hosts().into_iter().filter(|h| h.pooled).collect()
}
fn count(plugins: &[String], id: &str) -> usize {
    plugins.iter().filter(|p| p.as_str() == id).count()
}
fn load(path: &str, id: &str) -> Host {
    Host::wrap(Plugin::load(path, id, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message).expect("the plugin loads"), RATE, FRAMES as u32)
}

/// Two stereo outputs: port 0 for the nodes under test, port 1 for the one beside them.
struct Player {
    graph: Graph,
    audio: GraphAudio,
    buffer: Vec<f32>,
}
impl Player {
    fn new(inputs: Vec<Port>) -> Player {
        let (graph, audio) = Graph::with_layout(RATE, FRAMES as u32, inputs, vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }]).map_err(|r| r.0).unwrap();
        Player { graph, audio, buffer: vec![0.0; 4 * FRAMES] }
    }
    fn add(&mut self, path: &str, id: &str, port: u32, channels: u32) -> u32 {
        let n = self.graph.add(path, id).unwrap();
        self.graph.connect_notes(GRAPH_INPUT, n, &[]).unwrap();
        let out = self.graph.node(n).unwrap().host.ports(false, |ps| ps.first().map(|p| p.id)).unwrap_or(0);
        self.graph.connect_audio(&Connection { from: (n, out, 0), to: (GRAPH_OUTPUT, port, 0), channels, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
        n
    }
    fn host(&self, n: u32) -> std::sync::Arc<Host> {
        self.graph.node(n).unwrap().host.clone()
    }
    /// One block as a device's callback runs it, with its deadline set; false past the period.
    fn play(&mut self, events: &[Event]) -> bool {
        let start = Instant::now();
        self.audio.set_callback_deadline(steady_now() + (PERIOD.as_nanos() as f64 * 0.85) as i64);
        self.run(events);
        self.audio.set_callback_deadline(0);
        start.elapsed() <= PERIOD
    }
    /// Without a callback's deadline: a worker's block past its allowance is missed.
    fn play_unbounded(&mut self, events: &[Event]) {
        self.run(events);
    }
    fn run(&mut self, events: &[Event]) {
        let base = self.buffer.as_mut_ptr();
        let outs: Vec<*mut f32> = (0..4).map(|c| base.wrapping_add(c * FRAMES)).collect();
        self.audio.begin_block();
        self.audio.process(&outs, FRAMES as u32, None, events, None);
        self.graph.service();
    }
    fn port(&self, p: usize) -> Vec<f32> {
        self.buffer[2 * p * FRAMES..2 * (p + 1) * FRAMES].to_vec()
    }
}
/// A note on every 40 blocks, off 30 blocks later.
fn notes(block: u32) -> Vec<Event> {
    match block % 40 {
        0 => vec![Event::note(true, 60 + (block / 40 % 12) as i16, 0.8, 5, 0, 0)],
        30 => vec![Event::note(false, 60 + (block / 40 % 12) as i16, 0.0, 7, 0, 0)],
        _ => Vec::new(),
    }
}
fn pace(next: &mut Instant) {
    if let Some(wait) = next.checked_duration_since(Instant::now()) {
        std::thread::sleep(wait);
    }
    *next += PERIOD;
}

/// Placement by measured cost, any plugins in one host; a host stays when it is empty.
fn placement(f: &Fixtures, worker: &str) {
    place_in(worker, 2, FOUR_GIB);
    set_plugin_cost("org.kick.test.effect", 0.5);
    let mut loaded = vec![load(&f.normal, "org.kick.test.effect")];
    for _ in 0..6 {
        loaded.push(load(&f.normal, "org.kick.test.midi"));
    }
    let hosts = pooled();
    assert_eq!(hosts.len(), 2, "two plugin hosts for seven instances");
    let (heavy, light) = if count(&hosts[0].plugins, "org.kick.test.effect") > 0 { (&hosts[0], &hosts[1]) } else { (&hosts[1], &hosts[0]) };
    // The effect at .5 alone until five instruments at .1 make the other host as costly; the sixth joins the effect.
    assert!(
        heavy.plugins.len() == 2 && count(&heavy.plugins, "org.kick.test.midi") == 1 && count(&light.plugins, "org.kick.test.midi") == 5,
        "placed by cost: {} beside the effect, {} in the other host",
        heavy.plugins.len(),
        light.plugins.len()
    );
    assert!((heavy.cost - 0.6).abs() < 1e-9 && (light.cost - 0.5).abs() < 1e-9, "each host's cost: {}, {}", heavy.cost, light.cost);
    let before = pooled();
    loaded.clear();
    let after = pooled();
    let same = after.len() == before.len() && after.iter().zip(&before).all(|(a, b)| a.pid == b.pid && a.pid > 0 && a.plugins.is_empty());
    assert!(same, "the hosts stay, empty, when their instances go");
    // A memory limit (or a sample rate or block size) changed while running: the idle hosts made for the one before go
    // with the first load after, and no longer stay for good (issue 876).
    place_in(worker, 2, 2 << 30);
    let one = load(&f.normal, "org.kick.test.midi");
    let now = pooled();
    assert!(now.len() == 1 && before.iter().all(|b| b.pid != now[0].pid), "the hosts of the limit before are gone: {} hosts", now.len());
    drop(one);
    set_plugin_cost("org.kick.test.effect", 0.0);
}

/// Instruments and an effect after one of them, in two hosts, sound exactly as in the engine.
fn identical(f: &Fixtures, worker: &str) {
    let build = |p: &mut Player, hosts: u32| {
        place_in(worker, hosts, 5 << 30); // hosts apart from the earlier cases', which read the allowance below as they start
        let a = p.add(&f.normal, "org.kick.test.midi", 0, 2);
        p.add(&f.normal, "org.kick.test.midi", 0, 2);
        p.add(&f.normal, "org.kick.test.midi", 1, 2);
        let fx = p.graph.add(&f.normal, "org.kick.test.effect").unwrap();
        p.host(a).set_parameter(7, 0.3);
        let (ai, fi) = (p.host(a).ports(false, |ps| ps[0].id), p.host(fx).ports(true, |ps| ps[0].id));
        p.graph.connect_audio(&Connection { from: (a, ai, 0), to: (fx, fi, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
        let fo = p.host(fx).ports(false, |ps| ps[0].id);
        p.graph.connect_audio(&Connection { from: (fx, fo, 0), to: (GRAPH_OUTPUT, 1, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
        p.graph.commit(true).map_err(|r| r.0).unwrap();
    };
    // Identical sound, not timing: the blocks are played as fast as they run, and a host's block is waited for however long a loaded
    // machine holds it up. At a device's pace a block past its allowance is silence, which is not what is compared.
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("500000"));
    let (mut hosted, mut engine) = (Player::new(Vec::new()), Player::new(Vec::new()));
    build(&mut hosted, 2);
    build(&mut engine, 0);
    let (mut same, mut energy) = (true, 0f64);
    for block in 0..400 {
        hosted.play_unbounded(&notes(block));
        engine.play_unbounded(&notes(block));
        same = same && hosted.buffer == engine.buffer;
        energy += engine.buffer.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>();
    }
    fixture_env("OSCAIRN_WORKER_BUDGET_US", None);
    assert!(energy > 0.0 && same, "three instruments and an effect in plugin hosts sound as in the engine");
}

/// The owner's question: a host killed while it plays. The other host plays on, every block on time and exactly as before; the
/// engine's callbacks stay within the period; the dead host's two instances come back and play again.
#[allow(unsafe_code)] // kill(2) of the host, from another thread, as a crash comes
fn killed(f: &Fixtures, worker: &str) {
    let inputs = || vec![Port { id: 0, channels: 2 }];
    let (mut hosted, mut reference) = (Player::new(inputs()), Player::new(inputs()));
    let add = |p: &mut Player, port: u32, gain: f64| {
        let n = p.graph.add(&f.normal, "org.kick.test.effect").unwrap();
        p.host(n).set_parameter(7, gain);
        let (i, o) = (p.host(n).ports(true, |ps| ps[0].id), p.host(n).ports(false, |ps| ps[0].id));
        p.graph.connect_audio(&Connection { from: (GRAPH_INPUT, 0, 0), to: (n, i, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
        p.graph.connect_audio(&Connection { from: (n, o, 0), to: (GRAPH_OUTPUT, port, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0).unwrap();
        n
    };
    place_in(worker, 2, FOUR_GIB);
    // Placed by cost, the hosts empty: the first and third in one host, the second in the other.
    let (a1, b, a2) = (add(&mut hosted, 0, 0.25), add(&mut hosted, 1, 0.5), add(&mut hosted, 0, 0.125));
    hosted.graph.commit(true).map_err(|r| r.0).unwrap();
    place_in(worker, 0, FOUR_GIB);
    add(&mut reference, 0, 0.25);
    add(&mut reference, 1, 0.5);
    add(&mut reference, 0, 0.125);
    reference.graph.commit(true).map_err(|r| r.0).unwrap();
    let victim = pooled().iter().find(|h| count(&h.plugins, "org.kick.test.effect") == 2).map_or(0, |h| h.pid);
    assert!(victim > 0, "two effects share a host");
    let input = vec![0.5f32; 2 * FRAMES];
    let ins = [input.as_ptr(), input[FRAMES..].as_ptr()];
    let play = |p: &mut Player| {
        let base = p.buffer.as_mut_ptr();
        let outs: Vec<*mut f32> = (0..4).map(|c| base.wrapping_add(c * FRAMES)).collect();
        let start = Instant::now();
        p.audio.begin_block();
        p.audio.set_callback_deadline(steady_now() + (PERIOD.as_nanos() as f64 * 0.85) as i64);
        p.audio.process_with_listener(&ins, &outs, FRAMES as u32, None, &[], None, None);
        p.audio.set_callback_deadline(0);
        let ok = start.elapsed() <= PERIOD;
        p.graph.service();
        ok
    };
    realtime(PERIOD);
    let (mut over, mut back, mut steady, kill) = (0u32, 0u32, true, 200u32);
    let mut next = Instant::now();
    for block in 0..1200u32 {
        pace(&mut next);
        // From another thread, as a crash comes: not a system call of the audio thread's.
        if block == kill && victim > 0 {
            std::thread::spawn(move || {
                // SAFETY: the pid of a host process of ours.
                unsafe { libc::kill(victim as libc::pid_t, libc::SIGKILL) };
            });
        }
        if !play(&mut hosted) {
            over += 1;
        }
        play(&mut reference);
        steady = steady && hosted.port(1) == reference.port(1);
        if block > kill && back == 0 && hosted.host(a1).worker_statistics().restarts > 0 && hosted.host(a2).worker_statistics().restarts > 0 {
            back = block;
        }
    }
    let other = hosted.host(b).worker_statistics();
    // Without real time (sanitizers, virtual machines) the other host may miss blocks of its own: its sound must then match only
    // where it missed none, as in worker-failures.
    if f.timing || other.lateBlocks + other.silentBlocks == 0 {
        assert!(steady, "the other host's effect sounds exactly as without the kill, every block");
    }
    assert!(back > 0, "the killed host's two effects came back");
    let (restored, again) = (hosted.host(a1).worker_statistics(), hosted.host(a2).worker_statistics());
    if f.timing || restored.lateBlocks + restored.silentBlocks + again.lateBlocks + again.silentBlocks == 0 {
        assert_eq!(hosted.port(0), reference.port(0), "and play as before");
    }
    eprintln!("killed host: {over} callbacks past the period, the other host's late {} silent {}, back at block {back}", other.lateBlocks, other.silentBlocks);
    if f.timing {
        assert!(other.lateBlocks == 0 && other.silentBlocks == 0, "the other host missed no block: late {}, silent {}", other.lateBlocks, other.silentBlocks);
        assert_eq!(over, 0, "no callback past the period");
    }
}

/// A plugin crashing a shared host goes to a worker of its own and stays there; the other comes back in the host.
fn separated(f: &Fixtures, worker: &str) {
    place_in(worker, 2, FOUR_GIB);
    set_plugin_cost("org.kick.test.effect", 0.5);
    let _filler = load(&f.normal, "org.kick.test.effect"); // the costliest host: both below go to the other
    let mut p = Player::new(Vec::new());
    let a = p.add(&f.normal, "org.kick.test.midi", 0, 2);
    let c = p.add(&f.note_crash, "org.kick.test.synth", 1, 1); // a mono instrument
    p.graph.commit(true).map_err(|r| r.0).unwrap();
    let shared = pooled().iter().find(|h| count(&h.plugins, "org.kick.test.midi") > 0 && count(&h.plugins, "org.kick.test.synth") > 0).map_or(0, |h| h.pid);
    assert!(shared > 0, "the instrument and the crashing one share a host");
    // Its memory and CPU read meanwhile, as the engine's status reads them while the supervisor moves it to a worker of its own.
    let moving = std::sync::atomic::AtomicBool::new(true);
    let crashing = p.host(c);
    let (restarted_a, restarted_c) = std::thread::scope(|scope| {
        let status = scope.spawn(|| {
            let mut read = 0u64;
            while moving.load(std::sync::atomic::Ordering::SeqCst) {
                read += crashing.resident_bytes() + crashing.cpu_seconds() as u64;
            }
            read
        });
        let mut next = Instant::now();
        for block in 0..1500u32 {
            pace(&mut next);
            // Key 0 crashes the note_crash fixture.
            p.play(&if block == 20 { vec![Event::note(true, 0, 1.0, 5, 0, 0)] } else { Vec::new() });
            p.graph.service();
            if block > 20 && p.host(a).worker_statistics().restarts > 0 && p.host(c).worker_statistics().restarts > 0 && p.host(c).failure().is_empty() {
                break;
            }
        }
        moving.store(false, std::sync::atomic::Ordering::SeqCst);
        status.join().unwrap();
        (p.host(a).worker_statistics().restarts, p.host(c).worker_statistics().restarts)
    });
    assert!(restarted_a == 1 && restarted_c == 1, "both came back, once each: {restarted_a}, {restarted_c}");
    let (mut own, mut back) = (false, false);
    for h in plugin_hosts() {
        if !h.pooled && h.plugins == ["org.kick.test.synth"] && h.pid > 0 {
            own = true;
        }
        if h.pooled && count(&h.plugins, "org.kick.test.midi") > 0 && count(&h.plugins, "org.kick.test.synth") == 0 {
            back = true;
        }
    }
    assert!(own, "the crashing plugin is in a worker of its own");
    assert!(back, "the other is back in a plugin host, without it");
    let _later = load(&f.normal, "org.kick.test.synth");
    let alone = plugin_hosts().iter().filter(|h| !h.pooled && h.plugins == ["org.kick.test.synth"]).count();
    assert_eq!(alone, 2, "a later instance of that plugin gets a worker of its own too");
    set_plugin_cost("org.kick.test.effect", 0.0);
}

/// A plugin too slow in a shared host (the slow fixture, 2 ms a block) is silenced, never restarted while it finishes its blocks
/// (RFC 0045 step 5): the instrument beside it keeps its host and its voices.
fn too_slow(f: &Fixtures, worker: &str) {
    place_in(worker, 1, 3 << 30); // a host apart from the earlier cases'
    let mut p = Player::new(Vec::new());
    let a = p.add(&f.normal, "org.kick.test.midi", 0, 2);
    let s = p.add(&f.slow, "org.kick.test.effect", 1, 2);
    p.graph.commit(true).map_err(|r| r.0).unwrap();
    let mut next = Instant::now();
    for block in 0..1500u32 {
        // 4 s
        pace(&mut next);
        p.play_unbounded(&notes(block));
    }
    let (slow, beside) = (p.host(s).worker_statistics(), p.host(a).worker_statistics());
    let failure = p.host(s).failure();
    assert!(slow.silentBlocks > 94, "a plugin too slow for its host is silenced, more than a quarter second of blocks: {}", slow.silentBlocks);
    let alive = slow.restarts == 0 && beside.restarts == 0 && failure.is_empty() && p.host(a).failure().is_empty();
    assert!(alive, "and its host, which finishes its blocks, is never restarted: {} restarts, \"{failure}\"", slow.restarts);
}

/// Three plugins of 110 ms a block in one host: each waits longer than the 250 ms hang limit for the others' blocks, but the host
/// finishes one after another, so it is not hung (RFC 0045 step 5). Asleep, not computing: a busy Mac can hold a real-time thread that
/// computes this long back past the limit itself, which is a hang by the rule.
fn crawling(f: &Fixtures, worker: &str) {
    fixture_env("OSCAIRN_FIXTURE_BLOCK_US", Some("110000")); // read in the host's process, started here
    fixture_env("OSCAIRN_FIXTURE_ASLEEP", Some("1"));
    place_in(worker, 1, 6 << 30); // a host apart from the other cases'
    let mut p = Player::new(Vec::new());
    let nodes: Vec<u32> = (0..3).map(|_| p.add(&f.voices, "org.oscairn.test.voices", 0, 2)).collect();
    p.graph.commit(true).map_err(|r| r.0).unwrap();
    let (mut next, mut last, mut held_up) = (Instant::now(), Instant::now(), Duration::ZERO);
    for _ in 0..1125 {
        // 3 s
        pace(&mut next);
        held_up = held_up.max(last.elapsed());
        last = Instant::now();
        p.play_unbounded(&[]);
    }
    fixture_env("OSCAIRN_FIXTURE_BLOCK_US", None);
    fixture_env("OSCAIRN_FIXTURE_ASLEEP", None);
    for n in nodes {
        let (st, failure) = (p.host(n).worker_statistics(), p.host(n).failure());
        assert!(st.restarts == 0 && failure.is_empty(), "a host finishing blocks, each late past the hang limit, is not restarted: {} restarts, {} blocks, \"{failure}\"; this thread's longest wait between blocks {held_up:?}", st.restarts, st.blocks);
        assert!(st.blocks >= 3, "its plugins go on: {} blocks", st.blocks);
    }
}

/// One that stops (2 s in a block) is still a hang, whatever plays beside it: restarted, the plugin that hung in a worker of its own,
/// and the instrument beside it plays on.
fn stopped(f: &Fixtures, worker: &str) {
    fixture_env("OSCAIRN_FIXTURE_BLOCK_US", Some("2000000"));
    place_in(worker, 1, 7 << 30); // a host apart from the other cases'
    let mut p = Player::new(Vec::new());
    let a = p.add(&f.normal, "org.kick.test.midi", 0, 2);
    let h = p.add(&f.voices, "org.oscairn.test.voices", 1, 2);
    p.graph.commit(true).map_err(|r| r.0).unwrap();
    let (mut next, mut why) = (Instant::now(), String::new());
    for block in 0..750u32 {
        // 2 s
        pace(&mut next);
        p.play_unbounded(&notes(block));
        if why.is_empty() {
            why = p.host(h).failure();
        }
    }
    fixture_env("OSCAIRN_FIXTURE_BLOCK_US", None);
    assert!(why.contains("hung") && p.host(h).worker_statistics().restarts > 0, "a plugin that stopped is a hang, restarted: \"{why}\"");
    let (restarts, failure) = (p.host(a).worker_statistics().restarts, p.host(a).failure());
    assert!(restarts == 1 && failure.is_empty(), "the instrument beside it comes back once: {restarts} restarts, \"{failure}\"");
}

/// A host stopped again and again for memory, which no plugin is put down to (the leak fixture, 1 MiB a block past a 128 MiB limit), is
/// not given up with every plugin in it silent: its plugins go to workers of their own, and only the leaking one is given up.
fn leaking(f: &Fixtures, worker: &str) {
    place_in(worker, 1, 128 << 20);
    let mut p = Player::new(Vec::new());
    let a = p.add(&f.normal, "org.kick.test.midi", 0, 2);
    let l = p.add(&f.leak, "org.kick.test.stepped", 1, 2); // an ID no earlier case put in a worker of its own
    p.graph.commit(true).map_err(|r| r.0).unwrap();
    let mut next = Instant::now();
    for block in 0..6000u32 {
        pace(&mut next);
        p.play_unbounded(&notes(block));
        if p.host(l).failure().contains("not restarted") && p.host(a).failure().is_empty() && block % 40 == 39 {
            break;
        }
    }
    let failure = p.host(l).failure();
    assert!(failure.contains("too much memory") && failure.contains("not restarted"), "the leaking plugin is given up: \"{failure}\"");
    assert!(p.host(a).failure().is_empty(), "the instrument beside it is not: \"{}\"", p.host(a).failure());
    let apart = !plugin_hosts().iter().any(|h| count(&h.plugins, "org.kick.test.midi") > 0 && count(&h.plugins, "org.kick.test.stepped") > 0);
    assert!(apart, "the two are in workers of their own");
}

/// Stage 4's hook: instances loaded into and unloaded from the running hosts while one plays.
fn residency(f: &Fixtures, worker: &str) {
    let (mut hosted, mut reference) = (Player::new(Vec::new()), Player::new(Vec::new()));
    place_in(worker, 1, FOUR_GIB);
    let a = hosted.add(&f.normal, "org.kick.test.midi", 0, 2);
    hosted.graph.commit(true).map_err(|r| r.0).unwrap();
    place_in(worker, 0, FOUR_GIB);
    reference.add(&f.normal, "org.kick.test.midi", 0, 2);
    reference.graph.commit(true).map_err(|r| r.0).unwrap();
    place_in(worker, 1, FOUR_GIB);
    let done = std::sync::atomic::AtomicBool::new(false);
    let (same, over) = std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            realtime(PERIOD);
            let (mut same, mut over, mut next, mut block) = (true, 0u32, Instant::now(), 0u32);
            while !done.load(std::sync::atomic::Ordering::SeqCst) || block % 40 != 0 {
                pace(&mut next);
                if !hosted.play(&notes(block)) {
                    over += 1;
                }
                reference.play(&notes(block));
                same = same && hosted.buffer == reference.buffer;
                block += 1;
            }
            (same, over)
        });
        for _ in 0..5 {
            let _more: Vec<Host> = (0..3).map(|i| load(&f.normal, if i == 1 { "org.kick.test.effect" } else { "org.kick.test.midi" })).collect();
            std::thread::sleep(Duration::from_millis(50));
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        audio.join().unwrap()
    });
    let st = hosted.host(a).worker_statistics();
    if f.timing || st.lateBlocks + st.silentBlocks == 0 {
        assert!(same, "an instrument sounds as before while instances load into its host and leave it");
    }
    eprintln!("residency: {over} callbacks past the period, late {}, silent {}", st.lateBlocks, st.silentBlocks);
    if f.timing {
        assert!(st.lateBlocks == 0 && st.silentBlocks == 0 && over == 0, "and on time");
    }
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn plugin_hosts_share_a_pool_of_workers() -> Res {
    let Some([worker, normal, note_crash, slow, leak, voices]) =
        fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_NOTE_CRASH", "OSCAIRN_TEST_SLOW", "OSCAIRN_TEST_LEAK", "OSCAIRN_TEST_VOICES"])
    else {
        return Ok(());
    };
    let _home = Home::new("plugin-hosts")?;
    let f = Fixtures { normal, note_crash, slow, leak, voices, timing: !relaxed() };
    placement(&f, &worker);
    identical(&f, &worker);
    killed(&f, &worker);
    separated(&f, &worker);
    residency(&f, &worker);
    too_slow(&f, &worker);
    crawling(&f, &worker);
    stopped(&f, &worker);
    leaking(&f, &worker);
    place("", 0);
    Ok(())
}

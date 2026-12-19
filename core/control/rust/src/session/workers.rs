// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plugins in worker processes as the Session reports and guards them: session.status's failures and workers
//! (session.cpp's sessionStatus), engine.timing (engineTiming, blockTimes, audioStarted) and RFC 0045's load guard
//! (budget.cpp's measure, with no budget). The workers themselves, their restarts and giving up are the worker host's
//! (oscairn_engine_core::worker_host); the graph places each plugin where the placement policy says.
use super::{Session, SessionAudio, SessionStatus};
use oscairn_clap_host::oscairn_clap_statistics;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::timing::{BlockTiming, Snapshot};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::Arc;

/// engine.timing's callback histograms: the device callback's duration and its lateness (its start minus the last one's
/// plus a period; early counts as 0), recorded by the audio thread (block_times).
#[derive(Default)]
pub(super) struct CallbackTiming {
    callback: BlockTiming,
    lateness: BlockTiming,
    started: AtomicBool,  // the device (re)started since the last block: no lateness against a block before it
    last_start: AtomicI64, // the audio thread's own
}

/// The Session's: RFC 0045's load guard, and engine.timing's counts at its last reset, by worker.
pub(super) struct State {
    load_guard: bool, // OSCAIRN_LOAD_GUARD=off: a diagnostic and test setting, not a product mode
    timing_base: BTreeMap<usize, oscairn_clap_statistics>,
    events_base: BTreeMap<usize, u64>,
}
impl State {
    pub(super) fn new() -> State {
        State { load_guard: std::env::var("OSCAIRN_LOAD_GUARD").map_or(true, |g| g != "off"), timing_base: BTreeMap::new(), events_base: BTreeMap::new() }
    }
}

/// A plugin that failed (session.status's failures): its node, name and why.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerFailure {
    pub node: u32,
    pub name: String,
    pub reason: String,
}
/// A plugin in a worker (session.status's workers): its CPU seconds and memory, its last and longest block and its
/// allowance (microseconds), and its blocks past the allowance, played late and silenced.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerStatus {
    pub node: u32,
    pub name: String,
    pub cpu: f64,
    pub memory: u64,
    pub block: f64,
    pub block_max: f64,
    pub allowance: f64,
    pub late: u64,
    pub silent: u64,
}

/// engine.timing's worker (Control::Timing::Worker): each worker once, under the first node rendering through it.
#[derive(Clone, Debug, Default)]
pub struct WorkerTimingReport {
    pub node: u32,
    pub name: String,
    pub round_trip: Snapshot,
    pub allowance: f64,
    pub late: u64,
    pub silent: u64,
    pub collect: Snapshot,
    pub wake: Snapshot,
    pub run: Snapshot,
    pub busy: u64,
    pub miss_panics: u64,
    pub minor_faults: u64,
    pub major_faults: u64,
    pub cpu: Snapshot,
    pub involuntary_switches: u64,
    pub parts: Vec<String>,
    pub guard: Guard,
    pub called: u64,
    pub rested: u64,
    pub events: u64,
    pub most_events: u64,
    pub asleep: bool,
    pub control_silences: u64,
}
/// engine.timing's worker's load guard (Control::Timing::Worker::guard): over the nodes it renders, the largest voice
/// limit and what took it, and the sums of the rest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Guard {
    pub limit: f32,
    pub took: f32,
    pub faded: u64,
    pub faded_for_total: u64,
    pub choked: u64,
    pub faded_for_loss: u64,
    pub lost: u64,
    pub faded_for_deadline: u64,
    pub unfit: u64,
    pub importance_mismatch: u64,
    pub held_off: u64,
}
/// engine.timing's instance (Control::Timing::Instance): each plugin instance loaded, once.
#[derive(Clone, Debug, Default)]
pub struct InstanceTiming {
    pub plugin: String,
    pub memory: u64,
    pub in_use: bool,
    pub idle: f64,
    pub nodes: Vec<String>,
    pub parts: Vec<String>,
    pub worker: String,
}
/// engine.timing's open (Control::Timing::Open): the last Performance opened, its instances taken over (reused), kept as
/// they were (kept) and loaded, and milliseconds: the whole open, its read, and within the read the plugin loads, state
/// loads, resets, state saves and sounds prepared beside, then the publish.
// shortcut: no callbackMax (the audio callback's longest block in each phase): the Rust Session has no open phases for
// the audio thread to read yet.
#[derive(Clone, Debug, Default)]
pub struct OpenTiming {
    pub name: String,
    pub reused: u64,
    pub loaded: u64,
    pub kept: u64,
    pub total: f64,
    pub read: f64,
    pub load: f64,
    pub restore: f64,
    pub reset: f64,
    pub save: f64,
    pub beside: f64,
    pub publish: f64,
}
/// engine.timing (Control::Timing).
#[derive(Clone, Debug, Default)]
pub struct EngineTiming {
    pub callback: Snapshot,
    pub lateness: Snapshot,
    pub workers: Vec<WorkerTimingReport>,
    pub instances: Vec<InstanceTiming>,
    pub cores: String,
    pub open: OpenTiming,
}

/// An instance's identity: the plugin in a worker it is, else the host itself.
fn key(h: &Arc<Host>) -> usize {
    h.as_worker().map_or(Arc::as_ptr(h) as usize, |w| std::ptr::from_ref(w) as usize)
}

impl SessionStatus {
    /// Session::sessionStatus's plugin half: each node's missed blocks, its failure (a worker given up, a stand-in's
    /// reason), and, for a plugin in a worker, its CPU, memory and blocks; the nodes ringing out of the last Performance
    /// count their missed blocks too (issue 350).
    // shortcut: no output guard (the Rust graph has none yet), and a worker's counts since it loaded, not since this
    // Performance took it over (reusedBase_: no resident instances are taken over by count yet).
    pub(super) fn with_plugins(mut self, s: &Session) -> SessionStatus {
        for (&node, name) in &s.nodes {
            let Some(host) = s.graph.node(node).map(|n| n.host.clone()) else { continue };
            let st = host.worker_statistics();
            self.deadline_misses += st.deadlineMisses;
            self.late_blocks += st.lateBlocks;
            self.silent_blocks += st.silentBlocks;
            let why = host.failure();
            if !why.is_empty() {
                self.failures.push(WorkerFailure { node, name: name.clone(), reason: why });
            }
            let cpu = host.cpu_seconds();
            if cpu > 0.0 {
                self.workers.push(WorkerStatus {
                    node,
                    name: name.clone(),
                    cpu,
                    memory: host.resident_bytes(),
                    block: st.lastMicroseconds,
                    block_max: st.maximumMicroseconds,
                    allowance: st.allowanceMicroseconds,
                    late: st.lateBlocks,
                    silent: st.silentBlocks,
                });
            }
        }
        for &node in &s.performance.leaving {
            if s.nodes.contains_key(&node) {
                continue;
            }
            if let Some(host) = s.graph.node(node).map(|n| n.host.clone()) {
                let st = host.worker_statistics();
                self.deadline_misses += st.deadlineMisses;
                self.late_blocks += st.lateBlocks;
                self.silent_blocks += st.silentBlocks;
            }
        }
        self
    }
}

impl Session {
    /// budget.cpp's measure, with no CPU budget: RFC 0045's load guard, notes giving way before a block is missed.
    // shortcut: with a budget, measure()'s measurements and the shared budget from them are not ported yet (service's).
    pub(super) fn guard_load(&self) {
        if self.budget().cpu <= 0.0 {
            self.graph.set_voice_budget(if self.workers.load_guard { -1.0 } else { 0.0 });
        }
    }
    /// Session::loadGuard: notes give way by a budget, the load guard's or a CPU budget's.
    pub fn load_guard(&self) -> bool {
        self.graph.voice_budget() != 0.0
    }

    /// Session::audioStarted: the device (re)started; the callback's first blocks count as startup. Any thread.
    pub fn audio_started(&self) {
        let t = &self.shared.timing;
        t.started.store(true, Release);
        t.callback.warm_up();
        t.lateness.warm_up();
    }

    /// A Performance's change: its first blocks count as startup, the callback's and each worker's (engine.timing).
    pub(super) fn warm_up_timing(&self) {
        self.shared.timing.callback.warm_up();
        self.shared.timing.lateness.warm_up();
        for &node in self.nodes.keys() {
            if let Some(n) = self.graph.node(node) {
                for w in n.host.workers() {
                    w.timing().warm_up();
                }
            }
        }
    }

    /// engine.timing: the audio path's timing since the last reset (Session::engineTiming). reset: after reading, a new
    /// window starts with the next block.
    pub fn engine_timing(&mut self, reset: bool) -> EngineTiming {
        let c = &self.shared.timing;
        let mut t = EngineTiming { callback: c.callback.read(), lateness: c.lateness.read(), ..EngineTiming::default() };
        let hosts: Vec<(u32, Arc<Host>)> = self.nodes.keys().filter_map(|&n| self.graph.node(n).map(|x| (n, x.host.clone()))).collect();
        // Each worker once, under the first node rendering through it, with the parts of every node that does.
        let mut workers: Vec<(&oscairn_engine_core::WorkerPlugin, Vec<u32>)> = Vec::new();
        for (node, host) in &hosts {
            for w in host.workers() {
                match workers.iter_mut().find(|(x, _)| std::ptr::eq(*x, w)) {
                    Some(at) => at.1.push(*node),
                    None => workers.push((w, vec![*node])),
                }
            }
        }
        let since = |now: u64, then: u64| now - then.min(now);
        for (w, served) in &workers {
            let k = std::ptr::from_ref(*w) as usize;
            let r = w.timing();
            // The counts from the last reset (from the call, not the next block as the histograms).
            let st = w.worker_statistics();
            let base = self.workers.timing_base.get(&k).copied().unwrap_or_else(oscairn_engine_core::pool::no_statistics);
            let first = served.first().copied().unwrap_or(0);
            let (total, largest) = w.input_events(reset);
            let mut report = WorkerTimingReport {
                node: first,
                name: self.nodes.get(&first).cloned().unwrap_or_default(),
                round_trip: r.round_trip.read(),
                allowance: st.allowanceMicroseconds,
                late: since(st.lateBlocks, base.lateBlocks),
                silent: since(st.silentBlocks, base.silentBlocks),
                collect: r.collect.read(),
                wake: r.wake.read(),
                run: r.run.read(),
                busy: since(st.busyBlocks, base.busyBlocks),
                miss_panics: since(st.missPanics, base.missPanics),
                minor_faults: since(st.minorFaults, base.minorFaults),
                major_faults: since(st.majorFaults, base.majorFaults),
                cpu: r.cpu.read(),
                involuntary_switches: since(st.involuntarySwitches, base.involuntarySwitches),
                parts: Vec::new(),
                guard: Guard::default(),
                called: since(st.calledBlocks, base.calledBlocks),
                rested: since(st.restedBlocks, base.restedBlocks),
                events: since(total, self.workers.events_base.get(&k).copied().unwrap_or(0)),
                most_events: largest,
                asleep: w.asleep(),
                control_silences: since(st.controlSilences, base.controlSilences),
            };
            for p in &self.parts {
                if p.chain.iter().any(|n| served.contains(n)) {
                    report.parts.push(p.name.clone());
                }
            }
            // Each node its own instance (no shared instances yet, whose guard the C++ counts once for all their parts).
            let g = &mut report.guard;
            for c in served.iter().filter_map(|&n| self.graph.note_cost(n)) {
                g.limit = g.limit.max(c.lane_limit);
                g.took = g.took.max(c.lane_took);
                g.faded += c.stolen;
                g.faded_for_total += c.stolen_for_device;
                g.choked += c.hard_chokes;
                g.faded_for_loss += c.stolen_for_loss;
                g.lost += c.lost_blocks;
                g.faded_for_deadline += c.stolen_for_deadline;
                g.unfit += c.unfit_blocks;
                g.importance_mismatch += c.importance_mismatch;
                g.held_off += c.held_off;
            }
            if reset {
                self.workers.events_base.insert(k, total);
                r.reset();
                self.workers.timing_base.insert(k, st);
            }
            t.workers.push(report);
        }
        // A worker gone may leave its address to a new one: its counts go with it.
        let listed: BTreeSet<usize> = workers.iter().map(|(w, _)| std::ptr::from_ref(*w) as usize).collect();
        self.workers.events_base.retain(|k, _| listed.contains(k));
        self.workers.timing_base.retain(|k, _| listed.contains(k));
        if reset {
            c.callback.reset();
            c.lateness.reset();
        }
        // Each instance once: a node's workers, else the node's host, with the layout's nodes, parts and worker: "engine"
        // in the engine's process, else w1, w2 and so on as they first appear, the instances of one process alike.
        let mut seen: BTreeMap<usize, usize> = BTreeMap::new();
        let mut lanes: Vec<*const std::ffi::c_void> = Vec::new();
        let mut instance = |t: &mut EngineTiming, k: usize, plugin: String, memory: u64, lane: Option<*const std::ffi::c_void>, in_use: bool| -> usize {
            *seen.entry(k).or_insert_with(|| {
                let worker = match lane {
                    None => "engine".to_owned(),
                    Some(l) => {
                        let at = lanes.iter().position(|&x| x == l).unwrap_or_else(|| {
                            lanes.push(l);
                            lanes.len() - 1
                        });
                        format!("w{}", at + 1)
                    }
                };
                t.instances.push(InstanceTiming { plugin, memory, in_use, idle: 0.0, nodes: Vec::new(), parts: Vec::new(), worker });
                t.instances.len() - 1
            })
        };
        let id = |h: &Host| h.descriptor(|d| d.id.to_string_lossy().into_owned());
        let playing: BTreeSet<u32> = self.performance.leaving.iter().chain(self.nodes.keys()).copied().collect();
        for node in playing {
            let Some(h) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            let ws = h.workers();
            let at: Vec<usize> = if ws.is_empty() {
                vec![instance(&mut t, key(&h), id(&h), h.resident_bytes(), h.in_worker().then(|| h.lane()), true)]
            } else {
                ws.iter()
                    .map(|w| instance(&mut t, std::ptr::from_ref(*w) as usize, w.descriptor(|d| d.id.to_string_lossy().into_owned()), w.resident_bytes(), Some(w.lane()), true))
                    .collect()
            };
            let Some(name) = self.nodes.get(&node) else { continue }; // ringing out: not the open Performance's
            for i in at {
                let Some(entry) = t.instances.get_mut(i) else { continue };
                entry.nodes.push(if name.is_empty() { h.descriptor(|d| d.name.to_string_lossy().into_owned()) } else { name.clone() });
                for p in &self.parts {
                    if p.chain.contains(&node) && !entry.parts.contains(&p.name) {
                        entry.parts.push(p.name.clone());
                    }
                }
            }
        }
        // shortcut: an instance kept warm reads idle 0 s: the Rust Session keeps no time an instance went idle yet.
        for w in &self.performance.warm {
            if let Some(h) = &w.host {
                instance(&mut t, key(h), id(h), h.resident_bytes(), h.in_worker().then(|| h.lane()), false);
            }
        }
        t.cores = std::env::var("OSCAIRN_AUDIO_THREAD_CORES").unwrap_or_default();
        t.open.clone_from(&self.performance.last_open);
        t
    }
}

impl SessionAudio {
    /// Session::blockTimes: the device callback's start and end and its period, steady nanoseconds. Audio thread.
    // shortcut: no open phases (engine.timing's open callbackMax) recorded here yet.
    pub fn block_times(&mut self, start: i64, end: i64, period: i64) {
        let t = &self.shared.timing;
        t.callback.record(end - start, start, 0);
        if t.started.load(Acquire) {
            t.started.store(false, Relaxed);
            t.last_start.store(0, Relaxed);
        }
        let last = t.last_start.load(Relaxed);
        if last != 0 {
            t.lateness.record(start - (last + period), start, 0);
        }
        t.last_start.store(start, Relaxed);
    }
    /// realtime.h's callbackDeadline for this callback's blocks (steady nanoseconds; 0 none). Audio thread.
    pub fn set_callback_deadline(&mut self, at: i64) {
        self.graph.set_callback_deadline(at);
    }
}

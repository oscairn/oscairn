// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plugins in worker processes as the Session reports and guards them: session.status's failures and workers
//! (session.cpp's sessionStatus), engine.timing (engineTiming, blockTimes, audioStarted) and RFC 0045's load guard
//! (budget.cpp's measure, with no budget). The workers themselves, their restarts and giving up are the worker host's
//! (oscairn_engine_core::worker_host); the graph places each plugin where the placement policy says.
use super::{Session, SessionAudio, SessionStatus};
use oscairn_clap_host::oscairn_clap_statistics;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::timing::{BlockTiming, Snapshot, WARMUP_BLOCKS};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::*};
use std::sync::Arc;

/// engine.timing's callback histograms and the current Performance's callback phases.
#[derive(Default)]
pub(crate) struct CallbackTiming {
    pub(super) callback: BlockTiming,
    pub(super) lateness: BlockTiming,
    started: AtomicBool,
    last_start: AtomicI64,
    pub(super) open_phase: AtomicU32,
    phase_max_ns: [AtomicI64; 3],
    pub(super) after_blocks: AtomicU32,
}

/// A load's callback-phase guard: a failed read stops at phase 1 (performance.cpp:1137-1138).
pub(crate) struct OpenPhase {
    shared: Arc<CallbackTiming>,
}
impl Drop for OpenPhase {
    fn drop(&mut self) {
        let _ = self.shared.open_phase.compare_exchange(1, 0, AcqRel, Relaxed);
    }
}

#[derive(Clone, Debug, Default)]
pub struct CallbackMax {
    pub read: f64,
    pub publish: f64,
    pub after: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Open {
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
    pub callback_max: CallbackMax,
    /// Blocks its workers have lost since it was published: this Performance's, then the last one's ringing out.
    pub lost: [Lost; 2],
}

/// Blocks workers lost on one side of a Performance's change (engine.timing's open's `lost`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    pub late: u64,
    pub silent: u64,
    pub busy: u64,
    pub control_silences: u64,
}
impl Lost {
    fn of(st: &oscairn_clap_statistics) -> Lost {
        Lost { late: st.lateBlocks, silent: st.silentBlocks, busy: st.busyBlocks, control_silences: st.controlSilences }
    }
    fn each(self, other: Lost, f: impl Fn(u64, u64) -> u64) -> Lost {
        Lost {
            late: f(self.late, other.late),
            silent: f(self.silent, other.silent),
            busy: f(self.busy, other.busy),
            control_silences: f(self.control_silences, other.control_silences),
        }
    }
}
struct Counted {
    outgoing: bool,
    base: Lost,
    since: Lost,
    gone: bool,
}
/// Each worker of a Performance's change, by its instance: what it had lost when the change was published, and since.
/// session.status's sums are since each worker loaded and fall when one ends, so they cannot say what a change cost or
/// on which side (issue 865). A worker that ends keeps what it had lost; one loaded later is not the change's.
#[derive(Default)]
pub(super) struct OpenLoss(BTreeMap<usize, Counted>);
impl OpenLoss {
    /// The change published: `now` each worker's instance, whether it is the last Performance's, and its counts.
    pub(super) fn begin(now: impl IntoIterator<Item = (usize, bool, Lost)>) -> OpenLoss {
        let mut all = BTreeMap::new();
        for (key, outgoing, base) in now {
            // One on both sides is this Performance's.
            all.entry(key).or_insert(Counted { outgoing, base, since: Lost::default(), gone: false });
        }
        OpenLoss(all)
    }
    /// The counts now. A worker not among them has ended: its address may come again as another's, so it stays ended.
    pub(super) fn tally(&mut self, now: impl IntoIterator<Item = (usize, bool, Lost)>) {
        let mut seen = BTreeSet::new();
        for (key, _, lost) in now {
            if let Some(c) = self.0.get_mut(&key).filter(|c| !c.gone) {
                c.since = c.since.each(lost.each(c.base, u64::saturating_sub), u64::max); // a restarted worker counts from 0: never falling
                seen.insert(key);
            }
        }
        self.0.iter_mut().for_each(|(key, c)| c.gone |= !seen.contains(key));
    }
    pub(super) fn sides(&self) -> [Lost; 2] {
        let (mut incoming, mut outgoing) = (Lost::default(), Lost::default());
        for c in self.0.values() {
            let side = if c.outgoing { &mut outgoing } else { &mut incoming };
            *side = side.each(c.since, u64::saturating_add);
        }
        [incoming, outgoing]
    }
}

impl CallbackTiming {
    pub(crate) fn audio_started(&self) {
        if !self.started.swap(true, AcqRel) {
            self.callback.warm_up();
            self.lateness.warm_up();
        }
    }

    /// Session::openPerformance's phase 1, resetting only the three maxima (performance.cpp:1133-1138).
    pub(crate) fn begin_open(self: &Arc<Self>) -> OpenPhase {
        self.open_phase.store(1, Release);
        for most in &self.phase_max_ns {
            most.store(0, Relaxed);
        }
        OpenPhase { shared: self.clone() }
    }

    pub(crate) fn open_publishing(&self) {
        self.open_phase.store(2, Release);
    }

    pub(crate) fn open_published(&self) {
        self.open_phase.store(3, Release);
    }

    pub(crate) fn open_callback_max(&self) -> CallbackMax {
        CallbackMax {
            read: self.phase_max_ns[0].load(Relaxed) as f64 / 1e3,
            publish: self.phase_max_ns[1].load(Relaxed) as f64 / 1e3,
            after: self.phase_max_ns[2].load(Relaxed) as f64 / 1e3,
        }
    }

    /// session.cpp:682-695: callback duration, open-phase maxima, and lateness, with atomics only.
    pub(crate) fn block_times(&self, start: i64, end: i64, period: i64) {
        let ns = end - start;
        self.callback.record(ns, start, 0);
        let phase = self.open_phase.load(Acquire);
        if (1..=3).contains(&phase) {
            if let Some(most) = self.phase_max_ns.get((phase - 1) as usize) {
                if ns > most.load(Relaxed) {
                    most.store(ns, Relaxed);
                }
            }
            if phase == 3 {
                if self.after_blocks.fetch_add(1, Relaxed) + 1 >= WARMUP_BLOCKS {
                    let _ = self.open_phase.compare_exchange(3, 0, AcqRel, Relaxed);
                }
            } else {
                self.after_blocks.store(0, Relaxed);
            }
        }
        if self.started.swap(false, Acquire) {
            self.last_start.store(0, Relaxed);
        }
        let previous = self.last_start.load(Relaxed);
        if previous != 0 {
            self.lateness.record(start - (previous + period), start, 0);
        }
        self.last_start.store(start, Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn read(&self, reset: bool) -> (Snapshot, Snapshot) {
        let callback = self.callback.read();
        let lateness = self.lateness.read();
        if reset {
            self.callback.reset();
            self.lateness.reset();
        }
        (callback, lateness)
    }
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
/// engine.timing (Control::Timing), including the last Performance's open statistics.
#[derive(Clone, Debug, Default)]
pub struct EngineTiming {
    pub callback: Snapshot,
    pub lateness: Snapshot,
    pub workers: Vec<WorkerTimingReport>,
    pub instances: Vec<InstanceTiming>,
    pub cores: String,
    pub open: Open,
}

/// An instance's identity: the plugin in a worker it is, else the host itself.
fn key(h: &Arc<Host>) -> usize {
    h.as_worker().map_or(Arc::as_ptr(h) as usize, |w| std::ptr::from_ref(w) as usize)
}

impl SessionStatus {
    /// Session::sessionStatus's plugin half: each node's missed blocks, its failure (a worker given up, a stand-in's
    /// reason), and, for a plugin in a worker, its CPU, memory and blocks; the nodes ringing out of the last Performance
    /// count their missed blocks too (issue 350).
    // A worker's counts since it loaded, not since this Performance took it over (reusedBase_: no resident instances
    // are taken over by count yet).
    pub(super) fn with_plugins(mut self, s: &Session) -> SessionStatus {
        for (&node, name) in &s.nodes {
            let Some(host) = s.graph.node(node).map(|n| n.host.clone()) else { continue };
            let st = host.worker_statistics();
            self.deadline_misses += st.deadlineMisses;
            self.late_blocks += st.lateBlocks;
            self.silent_blocks += st.silentBlocks;
            let why = host.failure();
            let guard = s.graph.output_guard(node);
            self.bad_output_blocks += guard.0;
            if !why.is_empty() {
                self.failures.push(WorkerFailure { node, name: name.clone(), reason: why });
            } else if f64::from(guard.1) * f64::from(s.frames) >= 0.25 * s.rate {
                self.failures.push(WorkerFailure {
                    node,
                    name: name.clone(),
                    reason: format!(
                        "Plugin output out of range: {} blocks in a row not finite or past +120 dBFS, silenced",
                        guard.1
                    ),
                });
            }
            self.ui_channels.extend(host.ui_channels().into_iter().map(|c| (node, name.clone(), c)));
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
    /// Each node whose worker ever failed: how often, its name, and why the last time, also when it plays again since. Nodes
    /// that share a worker fail together.
    pub fn worker_failures(&self) -> BTreeMap<u32, (u64, WorkerFailure)> {
        let failed = |(&node, name): (&u32, &String)| {
            let host = &self.graph.node(node)?.host;
            let all: Vec<_> = host.workers().iter().map(|w| w.failures()).filter(|f| f.0 != 0).collect();
            let reason = all.last()?.1.clone();
            Some((node, (all.iter().map(|f| f.0).sum(), WorkerFailure { node, name: name.clone(), reason })))
        };
        self.nodes.iter().filter_map(failed).collect()
    }

    /// budget.cpp's measure: with no CPU budget RFC 0045's load guard, notes giving way before a block is missed; with one
    /// RFC 0018's shared budget, notes stolen within the budget's share of the block.
    // shortcut: guard_load(), not measure(), sets the voice budget every service tick.
    pub(super) fn guard_load(&self) {
        if self.graph.offline() {
            self.graph.set_voice_budget(0.0); // no time to keep to: every note plays (RFC 0047, #301)
            return;
        }
        let cpu = self.budget().cpu;
        if cpu <= 0.0 {
            self.graph.set_voice_budget(if self.workers.load_guard { -1.0 } else { 0.0 });
            return;
        }
        let frames = self.shared.block_frames.load(Relaxed);
        if frames != 0 {
            self.graph.set_voice_budget(cpu * f64::from(frames) / self.rate * 1e6);
        }
    }
    /// Session::loadGuard: notes give way by a budget, the load guard's or a CPU budget's.
    pub fn load_guard(&self) -> bool {
        self.graph.voice_budget() != 0.0
    }

    /// Session::audioStarted: the device (re)started; the callback's first blocks count as startup. Any thread.
    pub fn audio_started(&self) {
        self.shared.timing.audio_started();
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

    /// Each worker this Performance's nodes render through, then the last one's ringing out, with what it has lost.
    fn losses(&self) -> Vec<(usize, bool, Lost)> {
        let sides = [(false, self.nodes.keys().copied().collect::<Vec<u32>>()), (true, self.performance.leaving.iter().copied().collect())];
        let mut all = Vec::new();
        for (outgoing, nodes) in sides {
            for host in nodes.iter().filter_map(|&n| self.graph.node(n).map(|x| x.host.clone())) {
                all.extend(host.workers().into_iter().map(|w| (std::ptr::from_ref(w) as usize, outgoing, Lost::of(&w.worker_statistics()))));
            }
        }
        all
    }
    /// A Performance's change published: engine.timing's open counts its workers' lost blocks from here, by side.
    pub(super) fn begin_open_loss(&mut self) {
        self.performance.open_loss = OpenLoss::begin(self.losses());
    }
    /// Every service tick and before a report, so a worker that ends leaves what it lost in the change's count.
    pub(super) fn tally_open_loss(&mut self) {
        let now = self.losses();
        self.performance.open_loss.tally(now);
    }

    /// engine.timing: the audio path's timing since the last reset (Session::engineTiming). reset: after reading, a new
    /// window starts with the next block.
    pub fn engine_timing(&mut self, reset: bool) -> EngineTiming {
        self.tally_open_loss();
        let c = &self.shared.timing;
        let mut t = EngineTiming {
            callback: c.callback.read(),
            lateness: c.lateness.read(),
            open: self.performance.last_open.clone(),
            ..EngineTiming::default()
        };
        t.open.callback_max = c.open_callback_max();
        t.open.lost = self.performance.open_loss.sides();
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
                if self.nodes_of(p.id).is_ok_and(|ns| served.iter().any(|n| ns.contains(n))) {
                    report.parts.push(p.name.clone());
                }
            }
            // A shared instance's guard is the instance's, for all its parts: counted once, not per sound.
            let g = &mut report.guard;
            let mut engines = BTreeSet::new();
            for c in served.iter().filter_map(|&n| {
                let shared = self.graph.node(n).and_then(|x| x.host.context_ref().map(|c| Arc::as_ptr(&c.engine) as usize));
                shared.is_none_or(|e| engines.insert(e)).then(|| self.graph.instance_note_cost(n)).flatten()
            }) {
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
        let mut instance = |t: &mut EngineTiming, k: usize, plugin: String, memory: u64, lane: Option<*const std::ffi::c_void>, in_use: bool, idle: f64| -> usize {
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
                t.instances.push(InstanceTiming { plugin, memory, in_use, idle, nodes: Vec::new(), parts: Vec::new(), worker });
                t.instances.len() - 1
            })
        };
        let id = |h: &Host| h.descriptor(|d| d.id.to_string_lossy().into_owned());
        let playing: BTreeSet<u32> = self.performance.leaving.iter().chain(self.nodes.keys()).copied().collect();
        for node in playing {
            let Some(h) = self.graph.node(node).map(|n| n.host.context_ref().map_or_else(|| n.host.clone(), |c| c.engine.host.clone())) else { continue };
            let ws = h.workers();
            let at: Vec<usize> = if ws.is_empty() {
                vec![instance(&mut t, key(&h), id(&h), h.resident_bytes(), h.in_worker().then(|| h.lane()), true, 0.0)]
            } else {
                ws.iter()
                    .map(|w| instance(&mut t, std::ptr::from_ref(*w) as usize, w.descriptor(|d| d.id.to_string_lossy().into_owned()), w.resident_bytes(), Some(w.lane()), true, 0.0))
                    .collect()
            };
            let Some(name) = self.nodes.get(&node) else { continue }; // ringing out: not the open Performance's
            for i in at {
                let Some(entry) = t.instances.get_mut(i) else { continue };
                entry.nodes.push(if name.is_empty() { h.descriptor(|d| d.name.to_string_lossy().into_owned()) } else { name.clone() });
                for p in &self.parts {
                    if self.nodes_of(p.id).is_ok_and(|ns| ns.contains(&node)) && !entry.parts.contains(&p.name) {
                        entry.parts.push(p.name.clone());
                    }
                }
            }
        }
        // session.cpp:674-675: a warm instance reports the time since it was kept warm.
        let now = std::time::Instant::now();
        for w in &self.performance.warm {
            if let Some(h) = &w.host {
                let idle = now.duration_since(w.idle).as_secs_f64();
                instance(&mut t, key(h), id(h), h.resident_bytes(), h.in_worker().then(|| h.lane()), false, idle);
            }
        }
        t.cores = std::env::var("OSCAIRN_AUDIO_THREAD_CORES").unwrap_or_default();
        t
    }
}

impl SessionAudio {
    /// Session::blockTimes: the device callback's start and end and its period, steady nanoseconds. Audio thread.
    pub fn block_times(&mut self, start: i64, end: i64, period: i64) {
        self.shared.timing.block_times(start, end, period);
    }
    /// realtime.h's callbackDeadline for this callback's blocks (steady nanoseconds; 0 none). Audio thread.
    pub fn set_callback_deadline(&mut self, at: i64) {
        self.graph.set_callback_deadline(at);
    }
}

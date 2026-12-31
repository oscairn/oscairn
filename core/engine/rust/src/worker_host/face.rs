// SPDX-License-Identifier: AGPL-3.0-or-later
//! The worker host's face for its callers:
//! a node as a plugin the graph plays, with the description the worker gave kept in the CLAP host's types and its
//! WorkerTiming; the placement policy and this thread's placement group; and the module's free functions the Session calls
//! (loadPluginInWorker, prestartWorkers, checkWorkers, ReplyBound and the rest).
use super::audio::GroupRoute;
use super::node::Node;
use super::{Calls, Error, Placement, PlacementMode, PlacementPolicy, R};
use clap_sys::events::clap_event_transport;
use oscairn_clap_sys::{oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t};
use crate::timing::WorkerTiming;
use crate::worker::wire::Reader;
use oscairn_clap_host::event::Event;
use oscairn_clap_host::{oscairn_clap_statistics, Descriptor, Editor, Failure, Parameter, Port, Statistics};
use oscairn_clap_sys::{oscairn_effect_resources_t, oscairn_memory_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t, oscairn_voice_budget_note_t};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_void, CString};
use std::sync::atomic::Ordering::*;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

fn failure(e: Error) -> Failure {
    match e {
        Error::Invalid(m) => Failure::invalid(m),
        Error::Runtime(m) => Failure::runtime(m),
    }
}

// ---- What the Rust host is lent: the node's WorkerTiming (over timing.rs's) ----

unsafe extern "C" fn record(t: *mut c_void, which: u32, ns: i64, at: i64, cpu: i64) {
    // SAFETY: null, or the WorkerTiming a WorkerPlugin bound to its node, alive as long as the node.
    if let Some(t) = unsafe { t.cast::<WorkerTiming>().as_ref() } {
        t.measurement(which).record(ns, at, cpu);
    }
}
unsafe extern "C" fn warm_up(t: *mut c_void) {
    // SAFETY: as record.
    if let Some(t) = unsafe { t.cast::<WorkerTiming>().as_ref() } {
        t.warm_up();
    }
}
/// A worker's asset request answered from the resolver a node was given (Calls::answer's).
/// `user`: the one the worker runs as, whose files alone it may make assets of; 0: the engine's own.
pub type Answer = unsafe extern "C" fn(
    assets: *mut c_void,
    user: u32,
    request: *const u8,
    size: usize,
    keep: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    to: *mut c_void,
);
static ANSWER: OnceLock<Answer> = OnceLock::new();
/// The call that answers a worker's asset requests from the resolver given with set_assets (the host's store's: the
/// C++ AssetResolver's). The process's first holds.
pub fn set_answer(answer: Answer) {
    let _ = ANSWER.set(answer);
}
unsafe extern "C" fn answer(
    assets: *mut c_void,
    user: u32,
    request: *const u8,
    size: usize,
    keep: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    to: *mut c_void,
) {
    match ANSWER.get() {
        // SAFETY: the host's call, given what the worker host gives this one.
        Some(a) => unsafe { a(assets, user, request, size, keep, to) },
        None => {
            let failed = [&[crate::worker::wire::FAILED][..], b"No sound asset store"].concat();
            // SAFETY: the worker host's keep and vector, alive for the call.
            unsafe { keep(to, failed.as_ptr(), failed.len()) }
        }
    }
}
#[cfg(feature = "cost-counters")]
unsafe extern "C" fn count(t: *mut c_void, which: u32, n: u64) {
    // SAFETY: as record.
    if let Some(t) = unsafe { t.cast::<WorkerTiming>().as_ref() } {
        if let Some(c) = t.counted.get(which as usize) {
            c.fetch_add(n, Relaxed);
        }
    }
}
#[cfg(feature = "cost-counters")]
const COUNT: Option<unsafe extern "C" fn(*mut c_void, u32, u64)> = Some(count);
#[cfg(not(feature = "cost-counters"))]
const COUNT: Option<unsafe extern "C" fn(*mut c_void, u32, u64)> = None;
fn init() {
    super::set_calls(Calls { record: Some(record), warm_up: Some(warm_up), count: COUNT, answer: Some(answer) });
}

// ---- The placement policy (plugin_host.cpp's placementPolicy) and this thread's group (PlacementScope) ----

static POLICY: LazyLock<Mutex<PlacementPolicy>> = LazyLock::new(|| Mutex::new(PlacementPolicy::from_env()));
/// The process's placement policy: as OSCAIRN_PLUGIN_WORKER and the rest say until it is set. Control threads.
pub fn placement_policy() -> PlacementPolicy {
    POLICY.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}
pub fn set_placement_policy(p: PlacementPolicy) {
    *POLICY.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = p;
}

/// RFC 0045's plugin groups: the group the plugins loaded on this thread belong to (key; empty: none), and whether it is a
/// part's instrument or another plugin no audio reaches from a plugin (alone).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacementGroup {
    pub key: String,
    pub alone: bool,
}
thread_local!(static GROUP: RefCell<PlacementGroup> = RefCell::new(PlacementGroup::default()));
/// This thread's placement group while it lives, the one before it after.
pub struct PlacementScope(Option<PlacementGroup>);
impl PlacementScope {
    pub fn new(group: PlacementGroup) -> PlacementScope {
        PlacementScope(Some(GROUP.with(|g| g.replace(group))))
    }
}
impl Drop for PlacementScope {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            GROUP.with(|g| *g.borrow_mut() = previous);
        }
    }
}
pub fn placement_group() -> PlacementGroup {
    GROUP.with(|g| g.borrow().clone())
}
/// The groups for a graph's nodes from its audio connections (from, to; a source not among the nodes is outside), by the
/// rule the plan compiler groups by: a node no plugin's audio reaches is alone; one whose audio all comes from one group
/// that is not alone joins it; any other heads a group of its own. Keys are the group's first node, prefixed. A cycle's
/// nodes head their own.
pub fn placement_groups(nodes: &[String], audio: &[(String, String)], prefix: &str) -> BTreeMap<String, PlacementGroup> {
    struct Walk<'a> {
        known: BTreeSet<&'a str>,
        audio: &'a [(String, String)],
        prefix: &'a str,
        groups: BTreeMap<String, PlacementGroup>,
        visiting: BTreeSet<String>,
    }
    fn group(w: &mut Walk, n: &str) -> PlacementGroup {
        if let Some(g) = w.groups.get(n) {
            return g.clone();
        }
        if !w.visiting.insert(n.to_owned()) {
            let g = PlacementGroup { key: format!("{}{n}", w.prefix), alone: false };
            w.groups.insert(n.to_owned(), g.clone());
            return g;
        }
        let (mut from, mut joins, mut any): (Option<String>, bool, bool) = (None, true, false);
        let audio = w.audio;
        for (a, b) in audio {
            if b == n && a != n && w.known.contains(a.as_str()) {
                any = true;
                let g = group(w, a);
                if g.alone || from.as_ref().is_some_and(|f| *f != g.key) {
                    joins = false;
                }
                from = Some(g.key);
            }
        }
        w.visiting.remove(n);
        let g = match from {
            Some(from) if any && joins => PlacementGroup { key: from, alone: false },
            _ => PlacementGroup { key: format!("{}{n}", w.prefix), alone: !any },
        };
        w.groups.insert(n.to_owned(), g.clone());
        g
    }
    let mut w = Walk { known: nodes.iter().map(String::as_str).collect(), audio, prefix, groups: BTreeMap::new(), visiting: BTreeSet::new() };
    for n in nodes {
        group(&mut w, n);
    }
    w.groups
}

impl PlacementPolicy {
    /// Where a plugin of `id` loads: its override, else the standard.
    pub fn placement(&self, id: &str) -> PlacementMode {
        self.plugins.get(id).copied().unwrap_or(self.standard)
    }
}

// ---- The module's free functions (plugin_host.h's) ----

/// The requests made to workers since the engine started (workerRequests).
pub fn worker_requests() -> u64 {
    super::REQUESTS.load(Relaxed)
}
/// Worker processes failed since the engine started (workerFailures).
pub fn worker_failures() -> u64 {
    super::FAILURES.load(Relaxed)
}
/// checkWorkers: every worker that has exited, failed now as its supervisor would at its next check. How many.
pub fn check_workers() -> usize {
    super::check_workers()
}
/// RFC 0025, Linux: with a delegated cgroup v2 subtree (OSCAIRN_CGROUP), the engine moves itself into its engine/, before it
/// allocates much: memory stays charged where it was first touched. Said on stderr where it cannot.
pub fn join_engine_cgroup() {
    super::join_engine_cgroup();
}
/// orderMemory: the kernel told which workers (Host::lane) hold only opportunistic plugins, and what the engine holds.
pub fn order_memory(opportunistic: &[*const c_void]) {
    super::order_memory(opportunistic);
}
/// prestartWorkers: up to `count` worker processes for an open's loads, started at once; none with no workers or with the
/// pool's resident hosts.
pub fn prestart_workers(rate: f64, frames: u32, count: usize) {
    let policy = placement_policy();
    if policy.worker.is_empty() || policy.hosts != 0 {
        return;
    }
    init();
    super::prestart(&policy.worker, rate, frames, policy.memory_limit, policy.chain, count);
}
/// dropSpareWorkers: those prestart_workers started that no load took, ended.
pub fn drop_spare_workers() {
    super::drop_spares();
}
/// RFC 0045: a plugin's measured cost, a share of a block's time, by which its later instances are placed (setPluginCost).
pub fn set_plugin_cost(id: &str, share: f64) {
    super::set_plugin_cost(id.as_bytes(), share);
}
/// pluginHosts(): one worker process of the pool or of one plugin's own, with the plugins it holds.
pub struct PluginHostInfo {
    pub pid: i64,
    pub pooled: bool,
    pub cost: f64,
    pub plugins: Vec<String>,
}
/// Every plugin worker alive or down (pid 0), as pluginHosts() lists them.
pub fn plugin_hosts() -> Vec<PluginHostInfo> {
    super::pool::all()
        .iter()
        .map(|p| PluginHostInfo {
            pid: i64::from(p.live_pid()),
            pooled: p.pooled.load(std::sync::atomic::Ordering::SeqCst),
            cost: super::cost(&super::lock(&super::pool::HOSTS), p),
            plugins: super::lock(&p.nodes).iter().map(|n| String::from_utf8_lossy(n.get().id()).into_owned()).collect(),
        })
        .collect()
}
/// ReplyBound: for its scope on this thread, a request to a worker waits for its reply only while the worker makes progress.
pub struct ReplyBound(u64);
impl ReplyBound {
    pub fn new(stall: Duration) -> ReplyBound {
        ReplyBound(super::REPLY_STALL.with(|s| s.replace(stall.as_millis() as u64)))
    }
}
impl Drop for ReplyBound {
    fn drop(&mut self) {
        super::REPLY_STALL.with(|s| s.set(self.0));
    }
}

// ---- The audio thread's deadline for a worker (realtime.h's workerDeadline, set by the graph each wave) ----

thread_local!(static DEADLINE: Cell<(i64, bool)> = const { Cell::new((0, false)) });
/// steady_clock nanoseconds (0: none), and whether it replaces the allowance (step 6). The calling audio thread's.
pub fn set_worker_deadline(at: i64, only: bool) {
    DEADLINE.with(|d| d.set((at, only)));
}
fn deadline() -> (i64, bool) {
    DEADLINE.with(Cell::get)
}

// ---- A node as a plugin (RustWorkerHost) ----

fn text(bytes: String) -> CString {
    let bytes = bytes.into_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    CString::new(bytes.get(..end).unwrap_or_default()).unwrap_or_default()
}
fn read_ports(r: &mut Reader) -> R<Vec<Port>> {
    let n = r.count(16)?;
    let mut ports = Vec::new();
    for _ in 0..n {
        ports.push(Port { id: r.u32()?, name: text(r.str()?), channels: r.u32()?, flags: r.u32()? });
    }
    Ok(ports)
}
fn read_parameters(r: &mut Reader) -> R<Vec<Parameter>> {
    let n = r.count(84)?;
    let mut parameters = Vec::new();
    for _ in 0..n {
        let (id, name, module) = (r.u32()?, text(r.str()?), text(r.str()?));
        let (minimum, maximum, default_value) = (r.f64()?, r.f64()?, r.f64()?);
        // The host in the worker refuses these too, but the plugin there can write to the engine itself, and clamp panics on them.
        if !(minimum.is_finite() && maximum.is_finite() && default_value.is_finite() && minimum <= maximum) {
            return Err("Worker sent an invalid parameter range".into());
        }
        let (flags, widget, priority, range_high, group, role) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
        let (view, field, index) = (r.u32()?, r.u32()?, r.u32()?);
        let routings = r.u32()?;
        if routings > 128 {
            return Err("Worker sent too many algorithms".into());
        }
        let mut algorithms = Vec::new();
        for _ in 0..routings {
            let mut a = [0u8; 11];
            for b in &mut a {
                *b = r.u8()?;
            }
            algorithms.push(a);
        }
        let seconds = r.u32()?;
        if seconds > 128 {
            return Err("Worker sent too many times".into());
        }
        let mut times = Vec::new();
        for _ in 0..seconds {
            times.push(r.f64()?);
        }
        parameters.push(Parameter {
            id,
            name,
            module,
            minimum,
            maximum,
            default_value,
            flags,
            widget,
            priority,
            range_high,
            group,
            role,
            view,
            field,
            index,
            algorithms,
            seconds: times,
        });
    }
    Ok(parameters)
}

/// The editor a plugin declares, a message's last part (worker/mod.rs's put_editor); one that declares none has none.
fn read_editor(r: &mut Reader) -> R<Editor> {
    let mut editor = Editor::default();
    if r.at == r.data.len() {
        return Ok(editor);
    }
    for _ in 0..r.count(12)? {
        editor.tabs.push((r.u32()?, r.u32()?, text(r.str()?)));
    }
    for _ in 0..r.count(12)? {
        editor.params.push((r.u32()?, r.u32()?, r.raw()?.to_vec()));
    }
    Ok(editor)
}

/// A plugin in a worker process (RustWorkerHost): the node, its WorkerTiming, and the description the worker gave.
pub struct WorkerPlugin {
    node: Box<Node>, // first: dropped before the timing it records into
    timing: Box<WorkerTiming>,
    descriptor: Mutex<Descriptor>, // its editor read again with the parameters; control threads
    parameters: Mutex<(u64, Vec<Parameter>)>, // the revision they are of, and them; control threads
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    note_inputs: u32,
    note_outputs: u32,
    clap_notes: Vec<u8>,
    state: bool,
    contexts: u32,
    window: bool,
    snapshots: bool,
    ring_out: bool,
    saves_sounds: bool,
    context_buses: u32,
    voice_budget: bool,
    honors_volume: bool,
    sysex_in: bool,
    sysex_out: bool,
    wants: u8,
    ui_none: std::sync::atomic::AtomicBool, // its plugin said it has no UI channels: they are fixed at init, so not asked again
}

/// loadPluginInWorker: the policy's plugin hosts and chains, its own-host list, and this thread's group.
#[allow(clippy::too_many_arguments)]
pub fn load_in_worker(
    policy: &PlacementPolicy,
    path: &str,
    id: &str,
    rate: f64,
    frames: u32,
    offline: bool,
    memory_room: u64,
    assets: Option<oscairn_clap_host::oscairn_clap_assets>,
) -> Result<WorkerPlugin, Failure> {
    init();
    let group = placement_group();
    let place = Placement { hosts: policy.hosts, chain: policy.chain, own: policy.is_own_host(id), group: group.key.as_bytes(), alone: group.alone };
    let node = super::load_plugin(&policy.worker, path.as_bytes(), id.as_bytes(), rate, frames, offline, policy.memory_limit, memory_room, &place, assets)
        .map_err(failure)?;
    WorkerPlugin::new(node).map_err(failure)
}

/// The worker processes this process started and has not reaped yet, by pid, for kill_worker.
pub fn worker_pids() -> Vec<i64> {
    super::os::child_pids().into_iter().map(i64::from).collect()
}

/// Ends a worker of this process at once, by its WorkerPlugin::worker_pid (0: none): a request waiting on it fails.
pub fn kill_worker(pid: i64) {
    if let Ok(pid @ 1..) = super::os::Pid::try_from(pid) {
        super::os::kill_process(pid, super::os::SIGKILL);
    }
}

impl WorkerPlugin {
    /// The description as WorkerHost's constructor read it, the node's index left out.
    fn new(node: Box<Node>) -> R<WorkerPlugin> {
        let timing = Box::new(WorkerTiming::default());
        node.timing.store(std::ptr::from_ref(&*timing).cast_mut().cast(), SeqCst);
        let mut r = Reader::new(node.description.clone());
        let mut descriptor = Descriptor {
            path: text(r.str()?),
            id: text(r.str()?),
            name: text(r.str()?),
            vendor: text(r.str()?),
            version: text(r.str()?),
            description: text(r.str()?),
            ..Default::default()
        };
        for _ in 0..r.u32()? {
            descriptor.features.push(text(r.str()?));
        }
        for _ in 0..r.u32()?.min(64) {
            let lane = r.u32()?;
            descriptor.lanes.push((lane, text(r.str()?)));
        }
        let parameters = read_parameters(&mut r)?;
        let (inputs, outputs) = (read_ports(&mut r)?, read_ports(&mut r)?);
        let (note_inputs, note_outputs) = (r.u32()?, r.u32()?);
        let mut clap_notes = Vec::new();
        for _ in 0..note_inputs {
            clap_notes.push(r.u8()?);
        }
        let state = r.u8()? != 0;
        let contexts = r.u32()?;
        r.u8()?;
        let (window, snapshots, ring_out, saves_sounds) = (r.u8()? != 0, r.u8()? != 0, r.u8()? != 0, r.u8()? != 0);
        let context_buses = r.u32()?.min(64);
        let (voice_budget, honors_volume) = (r.u8()? != 0, r.u8()? != 0);
        let (sysex_in, sysex_out) = (r.u8()? != 0, r.u8()? != 0);
        let wants = r.u8()?;
        descriptor.editor = read_editor(&mut r)?;
        let revision = node.parameter_revision();
        Ok(WorkerPlugin {
            node,
            timing,
            descriptor: Mutex::new(descriptor),
            parameters: Mutex::new((revision, parameters)),
            inputs,
            outputs,
            note_inputs,
            note_outputs,
            clap_notes,
            state,
            contexts,
            window,
            snapshots,
            ring_out,
            saves_sounds,
            context_buses,
            voice_budget,
            honors_volume,
            sysex_in,
            sysex_out,
            wants,
            ui_none: std::sync::atomic::AtomicBool::new(false),
        })
    }
    fn params(&self) -> std::sync::MutexGuard<'_, (u64, Vec<Parameter>)> {
        self.parameters.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn failure(&self) -> String {
        self.node.failure()
    }
    /// The times its worker failed, and why the last time; kept when it plays again.
    pub fn failures(&self) -> (u64, String) {
        self.node.failures()
    }
    /// The store (the table's context, an AssetResolver for the answer set_answer gave) its worker's asset requests are answered
    /// from, and the table's items its list; none: neither.
    pub fn set_assets(&self, assets: Option<oscairn_clap_host::oscairn_clap_assets>) {
        self.node.set_assets(assets);
    }
    pub fn descriptor<T>(&self, f: impl FnOnce(&Descriptor) -> T) -> T {
        f(&self.descriptor.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
    pub fn parameters<T>(&self, f: impl FnOnce(&[Parameter]) -> T) -> T {
        f(&self.params().1)
    }
    pub fn ports<T>(&self, input: bool, f: impl FnOnce(&[Port]) -> T) -> T {
        f(if input { &self.inputs } else { &self.outputs })
    }
    pub fn note_input_ports(&self) -> u32 {
        self.note_inputs
    }
    pub fn note_output_ports(&self) -> u32 {
        self.note_outputs
    }
    pub fn uses_clap_notes(&self, port: u32) -> bool {
        self.clap_notes.get(port as usize).is_some_and(|&n| n != 0)
    }
    pub fn takes_sysex(&self) -> bool {
        self.sysex_in
    }
    pub fn emits_sysex(&self) -> bool {
        self.sysex_out
    }
    pub fn supports_state(&self) -> bool {
        self.state
    }
    pub fn sound_context_capacity(&self) -> u32 {
        self.contexts
    }
    pub fn has_window(&self) -> bool {
        self.window
    }
    pub fn prepares_snapshots(&self) -> bool {
        self.snapshots
    }
    pub fn offline(&self) -> bool {
        self.node.offline()
    }
    pub fn set_offline(&self, offline: bool) -> Result<(), Failure> {
        self.node.set_offline(offline).map_err(failure)
    }
    pub fn rings_out(&self) -> bool {
        self.ring_out
    }
    pub fn context_bus_count(&self) -> u32 {
        self.context_buses
    }
    pub fn saves_sounds(&self) -> bool {
        self.saves_sounds
    }
    pub fn voice_budget(&self) -> bool {
        self.voice_budget
    }
    pub fn honors_volume(&self) -> bool {
        self.honors_volume
    }
    pub fn wants_events(&self) -> u32 {
        u32::from(self.wants)
    }
    /// Moves once parameters() holds the rescan.
    pub fn revision(&self) -> u64 {
        self.params().0
    }
    pub fn value_rescans(&self) -> u64 {
        self.node.value_revision()
    }
    /// An info rescan keeps the parameters and their order: the description's copy read again when it moved.
    pub fn service(&self) {
        self.node.service();
        let revision = self.node.parameter_revision();
        if revision == self.params().0 {
            return;
        }
        let Ok(blob) = self.node.parameters_blob() else { return };
        let mut r = Reader::new(blob);
        if let (Ok(parameters), Ok(editor)) = (read_parameters(&mut r), read_editor(&mut r)) {
            self.descriptor.lock().unwrap_or_else(std::sync::PoisonError::into_inner).editor = editor;
            *self.params() = (revision, parameters);
        }
    }
    /// False where it cannot (the worker failed): the caller loads afresh, as for a plugin that cannot reset.
    pub fn reset(&self) -> bool {
        self.node.reset().unwrap_or(false)
    }
    pub fn reconfigure(&self, rate: f64, frames: u32) -> Result<(), Failure> {
        self.node.reconfigure(rate, frames).map_err(failure)
    }
    // A failed request leaves the room as it was: the worker failed, and its supervisor restarts it.
    pub fn set_memory_room(&self, bytes: u64) {
        let _ = self.node.set_memory_room(bytes);
    }
    pub fn set_active_outputs(&self, ports: u64) {
        self.node.set_active_outputs(ports);
    }
    pub fn show_window(&self, show: bool, title: &str) -> Result<(), Failure> {
        self.node.show_window(show, title.as_bytes()).map_err(failure)
    }
    pub fn declared_memory(&self) -> Option<oscairn_memory_t> {
        self.node.declared_memory().ok().flatten()
    }
    pub fn effect_resources(&self) -> Option<oscairn_effect_resources_t> {
        self.node.effect_resources().ok().flatten()
    }
    pub fn effect_context(&self) -> Result<WorkerPlugin, Failure> {
        WorkerPlugin::new(self.node.create_effect_context().map_err(failure)?).map_err(failure)
    }
    /// The scan helper's listing (RFC 0005): the plugin's provider never runs in the worker, nor in this process.
    pub fn presets(&self) -> Result<Vec<(String, String)>, Failure> {
        let (path, id) = self.descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
        crate::plugin::scan_presets(&path, &id)
    }
    pub fn parameter_value(&self, id: u32) -> f64 {
        self.node.parameter_value(id)
    }
    pub fn parameter_text(&self, id: u32, value: f64) -> Vec<u8> {
        self.node.parameter_text(id, value).unwrap_or_default()
    }
    /// parameter_text with the failure of the request, as its caller's exception was.
    pub fn try_parameter_text(&self, id: u32, value: f64) -> Result<Vec<u8>, Failure> {
        self.node.parameter_text(id, value).map_err(failure)
    }
    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        self.node.set_parameter(id, value)
    }
    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        self.node.parameter_gesture(id, begin)
    }
    pub fn send_event(&self, e: &Event) -> bool {
        self.node.send_event(e)
    }
    pub fn pop_output(&self) -> Option<Event> {
        self.node.pop_output()
    }
    pub fn save_state(&self, directory: &str) -> Result<(), Failure> {
        self.node.save_state(directory.as_bytes()).map_err(failure)
    }
    pub fn load_state(&self, directory: &str) -> Result<(), Failure> {
        self.node.load_state(directory.as_bytes()).map_err(failure)
    }
    pub fn save_snapshot(&self, directory: &str) -> Result<(), Failure> {
        self.node.save_snapshot(directory.as_bytes()).map_err(failure)
    }
    pub fn load_snapshot(&self, directory: &str) -> Result<(), Failure> {
        self.node.load_snapshot(directory.as_bytes()).map_err(failure)
    }
    pub fn load_preset(&self, uri: &str) -> Result<(), Failure> {
        self.node.load_preset(uri.as_bytes()).map_err(failure)
    }
    pub fn asset_dependencies(&self) -> Result<Vec<(String, String, String, bool)>, Failure> {
        let s = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        Ok(self.node.asset_dependencies().map_err(failure)?.into_iter().map(|(l, p, h, o)| (s(l), s(p), s(h), o)).collect())
    }
    pub fn has_item_choice(&self) -> bool {
        self.node.has_item_choice()
    }
    pub fn set_item(&self, picker: &str, type_: &str, item: Option<&oscairn_clap_sys::oscairn_item_t>) -> Result<(), Failure> {
        self.node.set_item(picker.as_bytes(), type_.as_bytes(), item).map_err(failure)
    }
    pub fn get_item(&self, picker: &str) -> Result<Option<(String, String)>, Failure> {
        let s = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        Ok(self.node.get_item(picker.as_bytes()).map_err(failure)?.map(|(i, h)| (s(i), s(h))))
    }
    /// None too when the worker did not answer in time: the caller keeps the numbers it has.
    pub fn widget_feed(&self, name: &str, known: Option<u32>) -> Option<oscairn_clap_host::FeedValues> {
        self.node.widget_feed(name.as_bytes(), known).ok().flatten()
    }
    pub fn ui_channels(&self) -> Vec<oscairn_clap_host::ui_channel::ChannelStatus> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.ui_none.load(Relaxed) {
            return Vec::new();
        }
        let Ok(Some(all)) = self.node.ui_channels() else { return Vec::new() };
        self.ui_none.store(all.is_empty(), Relaxed);
        all
    }
    /// None too when the worker did not answer in time: the UI asks again.
    pub fn ui_read(&self, name: &str) -> Option<oscairn_clap_host::ui_channel::Messages> {
        self.node.ui_read(name.as_bytes()).ok().flatten()
    }
    pub fn ui_send(&self, name: &str, data: &[u8]) -> Result<(), String> {
        self.node.ui_send(name.as_bytes(), data).map_err(|e| e.text().to_owned())?
    }
    pub fn sound_contexts(&self) -> Vec<oscairn_sound_context_info_t> {
        self.try_sound_contexts().unwrap_or_default()
    }
    /// The worker's context list, or its failure: `SoundContext::service` must not mark a failed read as seen.
    pub fn try_sound_contexts(&self) -> Result<Vec<oscairn_sound_context_info_t>, Failure> {
        self.node.sound_contexts().map_err(failure)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &self,
        name: &str,
        values: &[oscairn_sound_parameter_t],
        state: &str,
        preset: &str,
        sfz: &str,
        library: &str,
        directory: &str,
    ) -> Result<u32, Failure> {
        self.node
            .prepare_sound(name.as_bytes(), values, state.as_bytes(), preset.as_bytes(), sfz.as_bytes(), library.as_bytes(), directory.as_bytes())
            .map_err(failure)
    }
    pub fn select_sound(&self, id: u32, channel: i16) -> Result<bool, Failure> {
        self.node.select_sound(id, channel).map_err(failure)
    }
    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> Result<bool, Failure> {
        self.node.discard_sound(id, cut_tail).map_err(failure)
    }
    pub fn choke_retiring(&self) -> bool {
        self.node.choke_retiring().unwrap_or(false)
    }
    pub fn prepare_snapshot(&self, directory: &str) -> Result<[u32; 16], Failure> {
        self.node.prepare_snapshot(directory.as_bytes()).map_err(failure)
    }
    pub fn save_sound(&self, id: u32, directory: &str) -> Result<(), Failure> {
        self.node.save_sound(id, directory.as_bytes()).map_err(failure)
    }
    pub fn sound_values(&self, id: u32) -> Vec<oscairn_sound_parameter_t> {
        self.node.sound_values(id).unwrap_or_default()
    }

    // ---- The worker's own (PluginHost's worker calls) ----
    pub fn resident_bytes(&self) -> u64 {
        self.node.resident_bytes()
    }
    pub fn cpu_seconds(&self) -> f64 {
        self.node.cpu_seconds()
    }
    pub fn worker_pid(&self) -> i64 {
        self.node.worker_pid()
    }
    /// The worker process's audio thread, shared in a plugin host (PluginHost::lane).
    pub fn lane(&self) -> *const c_void {
        std::ptr::from_ref(self.node.process()).cast()
    }
    pub fn one_block_late(&self) -> bool {
        self.node.audio().extra
    }
    pub fn groupable(&self) -> bool {
        !self.one_block_late()
    }
    pub fn timing(&self) -> &WorkerTiming {
        &self.timing
    }
    /// Every field of the plugin's counters, the worker's and the host's.
    pub fn worker_statistics(&self) -> oscairn_clap_statistics {
        let n = &*self.node;
        let s = n.shared();
        let f = |a: &std::sync::atomic::AtomicU64| f64::from_bits(a.load(Relaxed));
        let p = n.owner();
        let late = n.late.load(Relaxed);
        let silent = n.silent.load(Relaxed);
        oscairn_clap_statistics {
            blocks: s.blocks.load(SeqCst),
            droppedEvents: s.droppedEvents.load(SeqCst) + n.sysex_drops.load(Relaxed) + n.carry_drops.load(Relaxed),
            processErrors: s.processErrors.load(SeqCst),
            lastMicroseconds: f(&s.lastMicroseconds),
            maximumMicroseconds: f(&s.maximumMicroseconds),
            deadlineMisses: n.deadline_misses(),
            controlSilences: s.controlSilences.load(SeqCst),
            idleBlocks: s.idleBlocks.load(SeqCst),
            restarts: p.restarted.load(Relaxed),
            lateBlocks: late,
            silentBlocks: silent,
            allowanceMicroseconds: p.budget() as f64 / 1e3,
            busyBlocks: n.busy_blocks.load(Relaxed),
            missPanics: n.miss_panics.load(Relaxed),
            minorFaults: s.minorFaults.load(Relaxed),
            majorFaults: s.majorFaults.load(Relaxed),
            involuntarySwitches: s.involuntarySwitches.load(Relaxed),
            calledBlocks: n.called.load(Relaxed),
            restedBlocks: n.rested.load(Relaxed),
            cpuMicroseconds: f(&s.cpuMicroseconds),
        }
    }
    pub fn statistics(&self) -> Statistics {
        let s = self.worker_statistics();
        Statistics {
            blocks: s.blocks,
            dropped_events: s.droppedEvents,
            process_errors: s.processErrors,
            last_microseconds: s.lastMicroseconds,
            maximum_microseconds: s.maximumMicroseconds,
            deadline_misses: s.deadlineMisses,
            control_silences: s.controlSilences,
            idle_blocks: s.idleBlocks,
            restarts: s.restarts,
            cpu_microseconds: s.cpuMicroseconds,
        }
    }
    pub fn input_events(&self, reset: bool) -> (u64, u64) {
        self.node.input_events(reset)
    }

    // ---- The audio thread's ----
    pub fn panic(&self) {
        self.node.panic();
    }
    pub fn output_events(&self) -> &[Event] {
        let (events, n) = self.node.output_events();
        if n == 0 || events.is_null() {
            return &[];
        }
        // SAFETY: the node's output list for the block taken, n events, until its next block.
        unsafe { std::slice::from_raw_parts(events, n as usize) }
    }
    pub fn output_event_drops(&self) -> u64 {
        self.node.shared().outputDrops.load(Relaxed)
    }
    pub fn block_microseconds(&self) -> f64 {
        f64::from_bits(self.node.shared().lastMicroseconds.load(Relaxed))
    }
    pub fn missed_blocks(&self) -> u64 {
        self.node.late.load(Relaxed) + self.node.silent.load(Relaxed)
    }
    pub fn asleep(&self) -> bool {
        self.node.asleep()
    }
    pub fn was_reset(&self) -> bool {
        self.node.was_reset()
    }
    pub fn events_kept(&self) -> bool {
        self.node.events_kept()
    }
    pub fn handed(&self) -> bool {
        self.node.handed()
    }
    pub fn rest(&self, frames: u32) -> bool {
        self.node.rest(frames)
    }
    /// The block's CPU time and wait (the core's `waited`), -1 each where unknown.
    pub fn block_times(&self) -> (f32, f32) {
        self.node.block_times().unwrap_or((-1.0, -1.0))
    }
    pub fn set_voice_limits(&self, limit: u32, contexts: &[oscairn_voice_budget_context_t]) {
        self.node.set_voice_limits(limit, contexts.as_ptr().cast(), contexts.len() as u32);
    }
    /// The limit and each context (context, limit, reserve, priority) last given the plugin.
    pub fn voice_limits_given(&self) -> (u32, Vec<(u32, u32, u32, u8)>) {
        let (limit, given) = self.node.voice_limits_given();
        (limit, given.iter().map(|c| (c.context, c.limit, c.reserve, c.priority)).collect())
    }
    pub fn voice_report(&self) -> (u32, f64, *const oscairn_voice_budget_note_t, u32) {
        self.node.voice_report()
    }
    pub fn importance_report(&self) -> (*const oscairn_voice_budget_importance_t, u32) {
        let (lists, n) = self.node.importance_report();
        (lists.cast(), n)
    }
    /// # Safety
    /// Its one audio thread; buffers and events as Instance::process.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn process(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        let (at, only) = deadline();
        self.node.set_deadline(at, only);
        self.node.process_block(inputs, ni, outputs, no, frames, events, count, transport.cast())
    }
    /// # Safety
    /// As process; the buffers stay the block's until finish_process.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn start_process(
        &self,
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        let (at, only) = deadline();
        self.node.set_deadline(at, only);
        self.node.start_process(inputs, ni, outputs, no, frames, events, count, transport.cast())
    }
    pub fn finish_process(&self) -> bool {
        let (at, only) = deadline();
        self.node.set_deadline(at, only);
        self.node.finish_process()
    }
    /// RFC 0045's plugin groups: each route's source a groupable plugin's node, as `route` gives it.
    /// # Safety
    /// As start_process; each route's source a live WorkerPlugin's node and its outputs the block's.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn start_grouped(
        &self,
        routes: &[GroupRoute],
        inputs: *const *const f32,
        ni: u32,
        outputs: *const *mut f32,
        no: u32,
        frames: u32,
        events: *const Event,
        count: u32,
        transport: *const clap_event_transport,
    ) -> bool {
        let (at, only) = deadline();
        self.node.set_deadline(at, only);
        self.node.start_grouped(routes.as_ptr(), routes.len() as u32, inputs, ni, outputs, no, frames, events, count, transport.cast())
    }
    /// A group route from this plugin's outputs (PluginHost::GroupRoute, its source named by its node).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn route(&self, outputs: *const *const f32, channels: u32, from: u32, to: u32, gain: f32, start: f32, end: f32, live: bool, first: bool) -> GroupRoute {
        GroupRoute { source: std::ptr::from_ref(&*self.node), source_outputs: outputs, source_channels: channels, from, to, gain, start, end, live, first }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }
    fn wire(a: &str, b: &str) -> (String, String) {
        (a.to_owned(), b.to_owned())
    }

    #[test]
    fn groups_as_the_plan_compiler_groups() {
        // A part: instrument alone, its inserts with it; a bus fed by two parts its own; a cycle's nodes their own.
        let nodes = s(&["synth", "delay", "reverb", "piano", "bus", "x", "y"]);
        let audio = vec![wire("synth", "delay"), wire("delay", "reverb"), wire("reverb", "bus"), wire("piano", "bus"), wire("x", "y"), wire("y", "x"), wire("outside", "piano")];
        let g = placement_groups(&nodes, &audio, "load-1/");
        let at = |n: &str| g.get(n).cloned().unwrap_or_default();
        assert_eq!(at("synth"), PlacementGroup { key: "load-1/synth".into(), alone: true });
        assert_eq!(at("delay"), PlacementGroup { key: "load-1/delay".into(), alone: false }, "after an instrument alone: a group of its own");
        assert_eq!(at("reverb"), PlacementGroup { key: "load-1/delay".into(), alone: false }, "joins the one group it hears");
        assert_eq!(at("piano"), PlacementGroup { key: "load-1/piano".into(), alone: true }, "a source outside the nodes is no plugin");
        assert_eq!(at("bus"), PlacementGroup { key: "load-1/bus".into(), alone: false }, "two groups: its own");
        assert!(!at("x").alone && !at("y").alone);
        assert_eq!(g.len(), nodes.len());
    }

    /// f64::clamp panics on such a range, which would end the engine at the next parameter set.
    #[test]
    fn a_parameter_range_no_clamp_takes_is_refused() {
        let blob = |minimum: f64, maximum: f64, default: f64| {
            let mut w = crate::worker::wire::Writer::default();
            w.u32(1).u32(7).str(b"Cutoff").str(b"").f64(minimum).f64(maximum).f64(default);
            (0..11).for_each(|_| {
                w.u32(0);
            });
            Reader::new(w.0)
        };
        assert!(read_parameters(&mut blob(0.0, 1.0, 0.5)).is_ok_and(|p| p.len() == 1));
        for (low, high, default) in [(f64::NAN, 1.0, 0.5), (0.0, f64::NAN, 0.5), (1.0, 0.0, 0.5), (0.0, f64::INFINITY, 0.5), (0.0, 1.0, f64::NAN)] {
            assert!(read_parameters(&mut blob(low, high, default)).is_err(), "{low}..{high}");
        }
    }

    #[test]
    fn scopes_nest_and_own_host_names_publishers() {
        assert_eq!(placement_group(), PlacementGroup::default());
        {
            let _a = PlacementScope::new(PlacementGroup { key: "a".into(), alone: true });
            {
                let _b = PlacementScope::new(PlacementGroup { key: "b".into(), alone: false });
                assert_eq!(placement_group().key, "b");
            }
            assert_eq!(placement_group(), PlacementGroup { key: "a".into(), alone: true });
        }
        assert_eq!(placement_group(), PlacementGroup::default());
        let mut p = PlacementPolicy::default();
        p.own_host.extend(["com.vendor.*".to_owned(), "org.one".to_owned(), "x*".to_owned()]);
        assert!(p.is_own_host("com.vendor.piano") && p.is_own_host("org.one"));
        assert!(!p.is_own_host("com.vendorx") && !p.is_own_host("org.one.two") && !p.is_own_host("xy"), "only an entry ending in .* names a publisher");
    }
}

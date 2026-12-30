// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin node in a worker (WorkerHost.cpp's WorkerHost): its shared block, its description, and its control requests;
//! the recovery record a restart gives back. Its audio path is audio.rs's.
use super::audio::Audio;
use super::{expect, lock, os, pool, read_pod, Engine, Error, Held, Process, OFFLINE_NS, R};
use crate::bindings::oscairn_worker_shared as Shared;
use crate::worker::sys;
use crate::worker::wire::{self, Reader, Writer};
use oscairn_clap_host::event::{Event, SysexPool};
#[cfg(target_os = "linux")]
use oscairn_clap_host::state;
use oscairn_clap_sys::{oscairn_effect_resources_t, oscairn_memory_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t};
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};

const CLAP_INVALID_ID: u32 = u32::MAX;
const CLAP_PARAM_IS_READONLY: u32 = clap_sys::ext::params::CLAP_PARAM_IS_READONLY;
pub(super) const MAX_IDS: usize = 64; // shortcut: sounds past MAX_IDS are left out of voice limits; raise it if an instance holds more
const QUIET_SERVICES: u32 = 25;
const FEED_WAIT_MS: i32 = 50; // how long the control thread waits for a widget's numbers before going on without them
const QUIET_FACTOR: i64 = 5; // see service

/// An asset reference: library, path, sha256, and whether it is optional.
pub(super) type AssetReference = (Vec<u8>, Vec<u8>, Vec<u8>, bool);
/// A parameter as the node needs it (the face keeps the whole description, parameters_blob).
#[derive(Clone, Copy)]
pub(super) struct Param {
    pub id: u32,
    pub flags: u32,
    pub default: f64,
}
/// A sound prepared on the engine, for a restart (Prepared).
struct Prepared {
    id: u32, // the engine's ID for it
    name: Vec<u8>,
    values: Vec<oscairn_sound_parameter_t>,
    state: Vec<u8>,
    preset: Vec<u8>,
    sfz: Vec<u8>,
    library: Vec<u8>,
    directory: Vec<u8>,
}
/// A snapshot prepared beside: its sounds, slot order; those discarded since.
struct Beside {
    directory: Vec<u8>,
    ids: Vec<u32>,
    gone: Vec<u32>,
}

/// What the node keeps under its process's control lock.
pub(super) struct NodeCtl {
    declared: Option<Option<oscairn_memory_t>>, // what it declared at its last activation, as far as known
    grown: u32,                                 // sound contexts prepared since then, each costing its declared context bytes (RFC 0025)
    params: Vec<Param>,
    params_blob: Vec<u8>,        // the parameters as the worker last described them (after a rescan the declared editor too), for the face
    window_title: Vec<u8>,       // the window the engine last opened, for a restarted worker
    active_outputs: Option<u64>, // the output ports the engine last said it takes sound from, for a restarted worker
    record: PathBuf,             // recovery record: state or snapshot
    snapshot_record: bool,
    fresh: bool,
    ids: BTreeMap<u32, u32>,     // engine sound ID -> worker sound ID
    base: Vec<u32>,              // the record's sounds, in slot order
    discarded: Vec<u32>,         // those discarded since
    pending_beside: Vec<Beside>, // since the record (record_asleep)
    prepared: Vec<Prepared>,
    selected: [u32; 16],
    next_id: u32,
    values: Vec<f64>,
    beside_record: bool, // the record is a snapshot prepared beside (RFC 0021)
}
/// The main thread's: service and pop_output.
struct Main {
    pending: Vec<Event>,
    next: usize,
    serviced: i64, // steady ns of the last service asked of the worker
}

/// A node's worker's control lock, and that worker kept alive while it is held (fields drop in order).
pub(super) struct Locked {
    _guard: Held<'static, ()>,
    _p: Arc<Process>,
}

pub(crate) struct Node {
    // The worker this node is in: owner keeps it (and lends it to threads without its control), proc is what the audio
    // thread and holders of the control read. Both change only when the node moves to a worker of its own, under both
    // workers' control, while it is not busy (restart).
    owner: Mutex<Arc<Process>>,
    proc_: AtomicPtr<Process>,
    engine: Arc<Engine>,
    root: bool,
    member: pool::Member,       // its placement group, there while a plugin of it is
    pub(super) node: AtomicU32, // the worker's index for this node; written under control
    pub(super) description: Vec<u8>,
    id: Vec<u8>,
    name: Vec<u8>,
    pub(super) index: HashMap<u32, u32>, // parameter ID -> index, fixed for the node's life
    pub(super) contexts: u32,
    pub(super) state: bool,
    effects: bool,
    pub(super) ring_out: bool,
    pub(super) saves_sounds: bool,
    pub(super) context_buses: u32,
    pub(super) voice_budget: bool,
    pub(super) wants: u8,
    // The shared block, kept across restarts.
    shm: i64,
    pub(super) done_event: sys::Event,
    pub(super) shared: *mut Shared,
    bytes: usize,
    pub(super) capacity: u32,
    // The block's channel counts, the engine's own: the worker may write anything into the shared block, so the audio thread
    // never reads these back from it. Set with the block, kept for the worker's whole life.
    pub(super) in_channels: u32,
    pub(super) out_channels: u32,
    // The SysEx pools' offsets in the block (0: none), the engine's own as the channel counts are.
    pub(super) input_pool: u32,
    pub(super) output_pool: u32,
    c: UnsafeCell<NodeCtl>,
    main: UnsafeCell<Main>,
    pub(super) a: UnsafeCell<Audio>,
    // What other threads read of it.
    resident: AtomicU64,                  // the last reading of resident_bytes
    pub(super) record_due: AtomicBool,    // pending_beside holds some: service reads it without control
    pub(super) saving: AtomicBool,        // record_asleep saving: start hands no block, carrying its events
    revision: AtomicU64,                  // moves with each info rescan the worker forwards
    pub(super) value_revision: AtomicU64, // moves with each request after which the worker's values may differ unannounced
    unreported: AtomicBool,               // the worker's host cannot tell (an LV2 plugin's)
    pub(super) requested: AtomicU32,
    pub(super) requested_at: AtomicI64,
    pub(super) busy: AtomicBool,
    offline: AtomicBool, // renders offline, whatever its worker started as (set_offline)
    // Blocks past the allowance: played late, or silenced (also those silenced at once while the worker was still busy,
    // which busy_blocks counts apart); panics sent right after a block not rendered (missed).
    pub(super) late: AtomicU64,
    pub(super) silent: AtomicU64,
    misses_told: AtomicU64, // the supervisor's: deadline_misses as it last put them in the log
    pub(super) busy_blocks: AtomicU64,
    pub(super) miss_panics: AtomicU64,
    pub(super) called: AtomicU64,
    pub(super) rested: AtomicU64,
    pub(super) events: AtomicU64,
    pub(super) most_events: AtomicU64,
    pub(super) missed: AtomicBool,
    pub(super) carry_drops: AtomicU64,
    pub(super) panic_later: AtomicBool,
    pub(super) replay_unconfirmed: AtomicBool,
    pub(super) replay_again: AtomicBool,
    pub(super) controls_reset: AtomicBool, // the plugin was reset: its controllers, bend and pressure are no more to replay
    pub(super) selections: [AtomicU32; 17], // slot 0: all channels; the control thread's count
    pub(super) sysex_drops: AtomicU64,
    pub(super) id_table: [AtomicU64; MAX_IDS], // engine sound ID << 32 | the worker's, as ids last had them (publish_ids)
    pub(super) id_count: AtomicU32,
    pub(super) id_version: AtomicU32,
    quiet: AtomicU32,                     // the services in a row it answered with nothing, to QUIET_SERVICES
    pub(super) timing: AtomicPtr<c_void>, // the face's WorkerTiming
    attached: AtomicBool,                 // made whole and adopted by its process: its drop disowns it and tells the worker
}
// SAFETY: used across the engine's threads as the C++ WorkerHost was, each field atomic or under the lock or thread it says.
unsafe impl Send for Node {}
// SAFETY: as Send.
unsafe impl Sync for Node {}

fn read_ports(r: &mut Reader) -> R<Vec<u32>> {
    let n = r.count(16)?;
    let mut channels = Vec::new();
    for _ in 0..n {
        r.u32()?;
        r.raw()?;
        channels.push(r.u32()?);
        r.u32()?;
    }
    Ok(channels)
}
/// The parameters of a description (readParameters), and their bytes for the face.
fn read_parameters(r: &mut Reader) -> R<(Vec<Param>, Vec<u8>)> {
    let from = r.at;
    let n = r.count(84)?;
    let mut params = Vec::new();
    for _ in 0..n {
        let id = r.u32()?;
        r.raw()?;
        r.raw()?;
        r.f64()?;
        r.f64()?;
        let default = r.f64()?;
        let flags = r.u32()?;
        for _ in 0..8 {
            // widget, priority, rangeHigh, group, role, view, field, index
            r.u32()?;
        }
        let routings = r.u32()?;
        if routings > 128 {
            return Err("Worker sent too many algorithms".into());
        }
        r.bytes(routings as usize * 11)?;
        let seconds = r.u32()?;
        if seconds > 128 {
            return Err("Worker sent too many times".into());
        }
        r.bytes(seconds as usize * 8)?;
        params.push(Param { id, flags, default });
    }
    Ok((params, r.data[from..r.at].to_vec()))
}
/// A side's channels, at most the worker's CLAP host's own cap: the worker may claim anything, and the block is sized by it.
fn sum_channels(ports: &[u32]) -> R<u32> {
    ports
        .iter()
        .try_fold(0u32, |n, &c| n.checked_add(c))
        .filter(|&n| n <= oscairn_clap_host::MAX_AUDIO_CHANNELS)
        .ok_or_else(|| "Worker described too many audio channels".into())
}

impl Node {
    /// Attaches a node the worker just described (index, description), of the engine a plugin loaded (root) or one an effect
    /// context was made from. One that cannot be is let go in the worker too, which stays in step. Under process control.
    pub(super) fn attach(worker: Arc<Process>, r: Reader, engine: Arc<Engine>, root: bool, member: pool::Member) -> R<Box<Node>> {
        let index = Reader { data: r.data.get(..r.at + 4).unwrap_or_default().to_vec(), at: r.at }.u32().unwrap_or(u32::MAX);
        let n = Node::described(worker.clone(), r, engine, root, member).inspect_err(|_| worker.decline(index, true))?;
        // From here its drop releases the block (and disowns nothing it was not adopted into).
        n.connect()?; // refused, the worker made no node
        n.audio().generation = n.process().generation.load(SeqCst); // a host restarted before this node came is not its restart
        if n.contexts != 0 {
            // The sounds present from the start keep their IDs.
            let present = n.worker_contexts().inspect_err(|_| worker.decline(index, false))?;
            present.iter().for_each(|c| n.remember(c, c.id));
        }
        n.publish_ids();
        n.process().adopt(&*n);
        n.attached.store(true, SeqCst);
        Ok(n)
    }
    /// attach's node with its shared block, the worker not yet told of it.
    fn described(worker: Arc<Process>, mut r: Reader, engine: Arc<Engine>, root: bool, member: pool::Member) -> R<Box<Node>> {
        let node = r.u32()?;
        let at = r.at;
        let _path = r.raw()?;
        let id = r.raw()?;
        let name = r.raw()?;
        for _ in 0..3 {
            r.raw()?; // vendor, version, description
        }
        for _ in 0..r.u32()? {
            r.raw()?;
        }
        for _ in 0..r.u32()?.min(64) {
            r.u32()?;
            r.raw()?;
        }
        let (params, params_blob) = read_parameters(&mut r)?;
        let inputs = read_ports(&mut r)?;
        let outputs = read_ports(&mut r)?;
        let note_inputs = r.u32()?;
        r.u32()?;
        for _ in 0..note_inputs {
            r.u8()?;
        }
        let state = r.u8()? != 0;
        let contexts = r.u32()?;
        let effects = r.u8()? != 0;
        r.u8()?; // window
        r.u8()?; // snapshots
        let ring_out = r.u8()? != 0;
        let saves_sounds = r.u8()? != 0;
        let context_buses = r.u32()?.min(64);
        let voice_budget = r.u8()? != 0;
        r.u8()?; // honors volume
        let sysex_in = r.u8()? != 0;
        let sysex_out = r.u8()? != 0;
        let wants = r.u8()?;
        let description = r.data[at..].to_vec(); // with the editor it declares, for the face

        // Shared block, sized for the ports and maximum block, handed over as a descriptor. Room for large blocks, a multiple
        // of the plugin's maximum, so the worker's host splits them exactly as an in-engine host would.
        let frames = worker.frames;
        let capacity = frames * 1u32.max(8192u32.div_ceil(frames));
        let ctx = context_buses * 2; // context output buses (draft 5), after the CLAP ports' channels
        let ring = if ring_out { 4 } else { 0 }; // the ring-out buffer, after the context buses
        if params.len() > crate::bindings::OSCAIRN_WORKER_MAX_PARAMETERS as usize {
            return Err("Worker described too many parameters".into());
        }
        let in_channels = sum_channels(&inputs)?;
        let out_channels = sum_channels(&outputs)? + ctx + ring;
        let pools_at = crate::worker::audio_end(in_channels, out_channels, capacity);
        let bytes = pools_at + (usize::from(sysex_in) + usize::from(sysex_out)) * size_of::<SysexPool>();
        let input_pool = if sysex_in { pools_at as u32 } else { 0 };
        let output_pool = if sysex_out { (pools_at + usize::from(sysex_in) * size_of::<SysexPool>()) as u32 } else { 0 };
        let name_of = format!("/osc-{}-{}", os::pid(), super::COUNTER.fetch_add(1, SeqCst));
        let (shm, memory, done_event) = os::block(&name_of, bytes)?;
        crate::worker::dirty_pages(memory, bytes); // no first write faults on the audio thread (Worker.h)
        let shared = memory.cast::<Shared>();
        // SAFETY: our new mapping, `bytes` long: the header zeroed (Shared()), the pools made, the engine's sizes written.
        unsafe {
            shared.write(std::mem::zeroed());
            let s = &mut *shared;
            s.sampleRate = 48000.0;
            // SysEx pools only where the plugin can take (send) SysEx: 256 KiB each, locked on both sides.
            if sysex_in {
                s.inputPool = input_pool;
                memory.add(input_pool as usize).cast::<u32>().write(0);
            }
            if sysex_out {
                s.outputPool = output_pool;
                memory.add(output_pool as usize).cast::<u32>().write(0);
            }
            s.inputChannels = in_channels;
            s.outputChannels = out_channels;
            s.contextBusChannels = ctx;
            s.ringOutChannels = ring;
            s.maxFrames = capacity;
            s.sampleRate = worker.rate();
            s.parameterCount = params.len() as u32;
            for (i, p) in params.iter().enumerate() {
                s.parameterValues[i].store(p.default.to_bits(), SeqCst);
            }
        }
        let index = params.iter().enumerate().map(|(i, p)| (p.id, i as u32)).collect();
        let a = Audio::new(&params, out_channels, in_channels, capacity, frames, sysex_in, sysex_out, worker.rate(), &id, worker.offline);
        let offline = AtomicBool::new(worker.offline);
        Ok(Box::new(Node {
            proc_: AtomicPtr::new(Arc::as_ptr(&worker).cast_mut()),
            owner: Mutex::new(worker),
            engine,
            root,
            member,
            node: AtomicU32::new(node),
            description,
            id,
            name,
            index,
            contexts,
            state,
            effects,
            ring_out,
            saves_sounds,
            context_buses,
            voice_budget,
            wants,
            shm,
            done_event,
            shared,
            bytes,
            capacity,
            in_channels,
            out_channels,
            input_pool,
            output_pool,
            c: UnsafeCell::new(NodeCtl {
                declared: None,
                grown: 0,
                params,
                params_blob,
                window_title: Vec::new(),
                active_outputs: None,
                record: PathBuf::new(),
                snapshot_record: false,
                fresh: false,
                ids: BTreeMap::new(),
                base: Vec::new(),
                discarded: Vec::new(),
                pending_beside: Vec::new(),
                prepared: Vec::new(),
                selected: [u32::MAX; 16],
                next_id: 1,
                values: Vec::new(),
                beside_record: false,
            }),
            main: UnsafeCell::new(Main { pending: Vec::with_capacity(4096), next: 0, serviced: 0 }),
            a: UnsafeCell::new(a),
            resident: AtomicU64::new(0),
            record_due: AtomicBool::new(false),
            saving: AtomicBool::new(false),
            revision: AtomicU64::new(0),
            value_revision: AtomicU64::new(0),
            unreported: AtomicBool::new(false),
            requested: AtomicU32::new(0),
            requested_at: AtomicI64::new(0),
            busy: AtomicBool::new(false),
            offline,
            late: AtomicU64::new(0),
            silent: AtomicU64::new(0),
            misses_told: AtomicU64::new(0),
            busy_blocks: AtomicU64::new(0),
            miss_panics: AtomicU64::new(0),
            called: AtomicU64::new(0),
            rested: AtomicU64::new(0),
            events: AtomicU64::new(0),
            most_events: AtomicU64::new(0),
            missed: AtomicBool::new(false),
            carry_drops: AtomicU64::new(0),
            panic_later: AtomicBool::new(false),
            replay_unconfirmed: AtomicBool::new(false),
            replay_again: AtomicBool::new(false),
            controls_reset: AtomicBool::new(false),
            selections: Default::default(),
            sysex_drops: AtomicU64::new(0),
            id_table: [const { AtomicU64::new(0) }; MAX_IDS],
            id_count: AtomicU32::new(0),
            id_version: AtomicU32::new(0),
            quiet: AtomicU32::new(0),
            timing: AtomicPtr::new(std::ptr::null_mut()),
            attached: AtomicBool::new(false),
        }))
    }

    pub(super) fn process(&self) -> &Process {
        // SAFETY: the owner keeps it alive; moved only while the node is idle under both controls.
        unsafe { &*self.proc_.load(Acquire) }
    }
    /// The worker this node is in, kept alive for the caller: one off the audio thread and without its control may meet a
    /// move_to that lets the old worker go.
    pub(super) fn owner(&self) -> Arc<Process> {
        lock(&self.owner).clone()
    }
    #[allow(clippy::mut_from_ref)]
    pub(super) fn ctl(&self) -> &mut NodeCtl {
        // SAFETY: under its process's control, which the caller holds.
        unsafe { &mut *self.c.get() }
    }
    #[allow(clippy::mut_from_ref)]
    fn main(&self) -> &mut Main {
        // SAFETY: the main thread's, which service and pop_output run on.
        unsafe { &mut *self.main.get() }
    }
    #[allow(clippy::mut_from_ref)]
    pub(super) fn audio(&self) -> &mut Audio {
        // SAFETY: the audio thread's, which every caller of this is on (or the node is idle).
        unsafe { &mut *self.a.get() }
    }
    pub(super) fn shared(&self) -> &Shared {
        // SAFETY: mapped for the node's life.
        unsafe { &*self.shared }
    }
    pub(super) fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }
    pub(super) fn is_root(&self) -> bool {
        self.root
    }
    pub(super) fn worker_node(&self) -> u32 {
        self.node.load(Relaxed)
    }
    /// Every block past its time: the plugin's own, and those played late or silenced.
    pub(super) fn deadline_misses(&self) -> u64 {
        self.shared().deadlineMisses.load(SeqCst) + self.late.load(Relaxed) + self.silent.load(Relaxed)
    }
    /// Those since the last call. The supervisor's thread.
    pub(super) fn new_misses(&self) -> u64 {
        let all = self.deadline_misses();
        let told = self.misses_told.swap(all, Relaxed);
        if all < told {
            all // a restarted worker's plugin counts from 0
        } else {
            all - told
        }
    }
    pub(super) fn id(&self) -> &[u8] {
        &self.id
    }
    pub(super) fn busy(&self) -> bool {
        self.busy.load(SeqCst)
    }

    /// The control lock of the worker this node is in. A node may move to a worker of its own while its worker restarts
    /// (RFC 0045), so the worker is looked up again once the lock is held.
    pub(super) fn locked(&self) -> Locked {
        loop {
            let p = self.owner();
            // SAFETY: Locked drops the guard before p, which keeps the mutex alive.
            let control: &'static Mutex<()> = unsafe { &*std::ptr::addr_of!(p.control) };
            let guard = lock(control);
            if Arc::ptr_eq(&p, &self.owner()) {
                return Locked { _guard: guard, _p: p };
            }
        }
    }
    pub(super) fn control_for(&self) -> R<Locked> {
        let p = self.owner();
        if p.failed.load(SeqCst) {
            return Err(p.failure().into());
        }
        let guard = self.locked();
        let p = self.owner();
        if p.failed.load(SeqCst) {
            return Err(p.failure().into());
        }
        Ok(guard)
    }
    /// Anything asked of the worker that changes it, not its service nor a plain question, ends the quiet that spaces the
    /// services out (service).
    fn header(&self, op: u8) -> Writer {
        if op != wire::SERVICE && op != wire::SOUND_CONTEXTS && op != wire::PARAMETER_TEXT && op != wire::SOUND_VALUES && op != wire::WIDGET_FEED && op != wire::UI_CHANNELS && op != wire::UI_READ {
            self.quiet.store(0, Relaxed);
        }
        let mut w = Writer(Vec::new());
        w.u8(op).u32(self.worker_node());
        w
    }
    fn ask(&self, w: &Writer) -> R<Reader> {
        self.process().exchange(&w.0, true)
    }
    fn request(&self, op: u8, args: &[u8]) -> R<Reader> {
        let _lock = self.control_for()?;
        let mut w = self.header(op);
        w.bytes(args);
        self.ask(&w)
    }

    /// A request that reads the state in `directory`, its last argument. A sandboxed worker (Linux) reads a copy in a folder it
    /// cannot change, under a root engine its group's alone: what a Performance keeps is closed to it. Under control.
    fn ask_loaded(&self, mut w: Writer, directory: &[u8]) -> R<Reader> {
        #[cfg(target_os = "linux")]
        if self.process().user != 0 {
            use std::os::unix::fs::{chown, PermissionsExt};
            struct Lent(std::path::PathBuf);
            impl Drop for Lent {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let p = self.process();
            let lent = Lent(state::temporary_folder(super::outer(p.user, &p.records)).ok_or("Cannot create state working directory")?);
            // A recovery record is in the worker's own folder: only its own files, no link of root's that it put there.
            let owner = path_of(directory).starts_with(&p.records).then_some(p.user);
            state::copy_bundle(path_of(directory), &lent.0, owner).map_err(state_error)?;
            if oscairn_clap_host::isolated::PLUGIN_USERS.contains(&p.user) {
                let shared = chown(&lent.0, None, Some(p.user)).and_then(|()| std::fs::set_permissions(&lent.0, std::fs::Permissions::from_mode(0o750)));
                shared.map_err(|e| format!("Cannot hand a plugin worker its state: {e}"))?;
            }
            w.str(path_bytes(&lent.0));
            return self.ask(&w);
        }
        w.str(directory);
        self.ask(&w)
    }
    /// A request that saves to `directory`, its last argument. A sandboxed worker (Linux) saves into its own folder,
    /// and the engine publishes a copy of what it finds there. Under control.
    fn ask_saved(&self, mut w: Writer, directory: &[u8]) -> R<()> {
        #[cfg(target_os = "linux")]
        if self.process().user != 0 {
            let bundle = state::Bundle::new(&String::from_utf8_lossy(directory)).map_err(state_error)?;
            let saved = self.process().records.join("saved");
            w.str(path_bytes(&saved));
            let copied = self.ask(&w).and_then(|_| state::copy_bundle(&saved, &bundle.temporary, Some(self.process().user)).map_err(state_error));
            let _ = std::fs::remove_dir_all(&saved);
            copied?;
            return bundle.publish().map_err(state_error);
        }
        w.str(directory);
        self.ask(&w).map(|_| ())
    }

    /// Hands the worker this node's shared block, which it maps, then answers. Under control.
    fn connect(&self) -> R<()> {
        let (p, socket) = (self.process(), self.process().socket());
        p.in_step(wire::send(socket, &[1]))?;
        os::send_mapping(socket, self.shm, self.done_event).map_err(|e| p.lost(&e))?; // the worker waits for it
        expect(p.in_step(p.receive(socket))?).map(|_| ())
    }
    fn release(&self) {
        os::unblock(self.shm, self.shared.cast(), self.bytes, self.done_event);
        let r = &self.ctl().record;
        if !r.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(r);
        }
    }

    /// A restarted worker described this node again: attach it to the same shared block, the new worker starting idle. Under
    /// control.
    pub(super) fn reconnect(&self, reply: &mut Reader, _p: &Process) -> R<()> {
        self.node.store(reply.u32()?, Relaxed);
        if reply.data[reply.at..] != self.description[..] {
            return Err("the plugin changed".into());
        }
        self.ctl().grown = 0; // restore counts the sounds it prepares again
        let s = self.shared();
        s.panic.store(0, SeqCst);
        s.crashed.store(0, SeqCst);
        s.waiting.store(0, SeqCst);
        let r = self.requested.load(SeqCst);
        s.request.store(r, SeqCst);
        s.done.store(r, SeqCst);
        self.connect()
    }

    /// After a restart: the recovery record (state or snapshot), then the prepared sounds made since and their selections,
    /// then the parameter values the old worker last published. Under control.
    pub(super) fn restore(&self) -> R<()> {
        let c = self.ctl();
        if self.offline() != self.process().offline {
            let mut w = self.header(wire::RECONFIGURE);
            w.f64(self.process().rate()).u8(u8::from(self.offline()));
            self.ask(&w)?;
        }
        if !c.record.as_os_str().is_empty() {
            self.ask_loaded(self.header(if c.snapshot_record { wire::LOAD_SNAPSHOT } else { wire::LOAD_STATE }), path_bytes(&c.record))?;
        }
        if self.contexts != 0 {
            let present = self.worker_contexts()?;
            if present.len() != c.base.len() {
                return Err("the restored sounds differ".into());
            }
            let mut map: BTreeMap<u32, u32> = c.base.iter().zip(&present).map(|(b, p)| (*b, p.id)).collect();
            for id in c.discarded.clone() {
                let mut w = self.header(wire::DISCARD_SOUND);
                w.u32(*map.get(&id).ok_or("map::at")?).u8(1);
                self.ask(&w)?;
            }
            for i in 0..c.prepared.len() {
                let worker = self.prepare(i)?;
                if worker == CLAP_INVALID_ID {
                    return Err("a prepared sound was rejected".into());
                }
                map.insert(c.prepared[i].id, worker);
            }
            // Snapshots prepared beside since the record (record_asleep): prepared again, their new sounds in slot order as
            // before, each one's sounds discarded since going at once. One that no longer fits is left out: its parts keep
            // what their channels select, the instance plays.
            for b in &c.pending_beside {
                let before: BTreeSet<u32> = self.worker_contexts()?.iter().map(|c| c.id).collect();
                if let Err(e) = self.ask_loaded(self.header(wire::PREPARE_SNAPSHOT), &b.directory) {
                    eprintln!(
                        "oscairn: {}: a restarted worker left out the sounds prepared beside from {}: {}",
                        String::from_utf8_lossy(&self.id),
                        String::from_utf8_lossy(&b.directory),
                        e.text()
                    );
                    continue;
                }
                let mut fresh: Vec<u32> = self.worker_contexts()?.iter().map(|c| c.id).filter(|id| !before.contains(id)).collect();
                fresh.sort_unstable();
                if fresh.len() != b.ids.len() {
                    return Err("the sounds prepared beside differ".into());
                }
                for (i, f) in fresh.iter().enumerate() {
                    map.insert(b.ids[i], *f);
                }
                for id in &b.gone {
                    let mut w = self.header(wire::DISCARD_SOUND);
                    w.u32(*map.get(id).ok_or("map::at")?).u8(1);
                    self.ask(&w)?;
                    map.remove(id);
                }
            }
            for id in &c.discarded {
                map.remove(id);
            }
            c.ids = map;
            self.publish_ids();
            for ch in 0..16u32 {
                if let Some(&w) = c.ids.get(&c.selected[ch as usize]) {
                    let mut q = self.header(wire::SELECT_SOUND);
                    q.u32(w).u32(ch);
                    self.ask(&q)?;
                }
            }
            c.fresh = true;
        }
        // Only values that differ from what the new worker published, to stay within its event queue. None after a snapshot
        // prepared beside, nor where the channels select different sounds (parts sharing the instance): what was sent to
        // each channel is replayed instead. shortcut: edits through setParameter (to all channels) made after such a switch,
        // or before the instance came to be shared, are lost; channel-addressed ones are replayed (start).
        let one_sound = self.contexts == 0 || c.selected.iter().all(|id| *id == c.selected[0]);
        if !c.beside_record && one_sound {
            for i in 0..c.values.len() {
                if c.params[i].flags & CLAP_PARAM_IS_READONLY == 0 && f64::from_bits(self.shared().parameterValues[i].load(SeqCst)) != c.values[i] {
                    let mut w = self.header(wire::SET_PARAMETER);
                    w.u32(c.params[i].id).f64(c.values[i]);
                    self.ask(&w)?;
                }
            }
        }
        // The plugin's window, as the engine last asked; one that will not open does not stop the restart. shortcut: a window
        // the person closed in the old worker opens again; the worker does not report closing.
        if !c.window_title.is_empty() {
            let mut w = self.header(wire::WINDOW);
            w.u8(1).str(&c.window_title);
            let _ = self.ask(&w);
        }
        if let Some(ports) = c.active_outputs {
            let mut w = self.header(wire::ACTIVE_OUTPUTS);
            w.u64(ports);
            self.ask(&w)?; // the ports the engine takes sound from, as last told
        }
        self.value_revision.fetch_add(1, Relaxed); // the new worker's values, as restored
        Ok(())
    }
    pub(super) fn capture(&self) {
        let c = self.ctl();
        c.values = (0..c.params.len()).map(|i| f64::from_bits(self.shared().parameterValues[i].load(SeqCst))).collect();
    }
    /// RFC 0045: into a worker of its own, which starts failed and is restarted with it. Under both workers' control while
    /// the node is not busy (restart).
    pub(super) fn move_to(&self, to: &Arc<Process>) {
        self.process().disown(self);
        let mut owner = lock(&self.owner);
        let _old = std::mem::replace(&mut *owner, to.clone()); // let go after proc_ points away
        self.proc_.store(Arc::as_ptr(to).cast_mut(), Release);
        drop(owner);
        to.adopt(self);
    }
    /// When it was last handed a block (steady ns; 0 none yet), each one handed only once the one before it was done.
    pub(super) fn handed_at(&self) -> i64 {
        self.requested_at.load(Acquire)
    }
    /// The supervisor's per-node checks: a worker marked as crashing, or a block left unanswered past the hang limit with
    /// the worker making no progress: `progress`, when a node of it was last handed a block. Blocks finished late are
    /// load, for the guard to shed, never a restart (RFC 0045 step 5).
    pub(super) fn trouble(&self, now: i64, progress: i64, p: &Process) -> String {
        let signal = self.shared().crashed.load(SeqCst);
        if signal != 0 {
            return format!("Plugin worker crashed (signal {signal})");
        }
        let since = self.handed_at();
        let waiting = self.shared().done.load(Acquire) != self.requested.load(Acquire);
        let limit = if self.offline() { OFFLINE_NS } else { p.hang_limit_ns };
        if waiting && since != 0 && now - progress.max(since) > limit {
            return format!("Plugin hung: a block was not finished within {} ms", limit / 1_000_000);
        }
        String::new()
    }
    pub(super) fn recovered(&self) {
        self.requested_at.store(0, SeqCst);
    }

    pub fn failure(&self) -> String {
        self.owner().failure()
    }
    pub fn failures(&self) -> (u64, String) {
        self.owner().failures()
    }

    /// Like the in-engine host's, never fails: a worker that fails here is the supervisor's to handle, and failing would stop
    /// the graph servicing its other nodes.
    pub fn service(&self) {
        if self.record_due.load(Relaxed) {
            if let Ok(_lock) = self.control_for() {
                self.record_asleep();
            }
        }
        let interval = super::service_interval_ms();
        if interval != 0 {
            // A worker that has had nothing to say for a while is asked every QUIET_FACTOR intervals, until it says something
            // or is asked anything else (RFC 0045).
            let now = sys::steady_ns();
            let m = self.main();
            let every = if self.quiet.load(Relaxed) >= QUIET_SERVICES { QUIET_FACTOR * interval } else { interval } * 1_000_000;
            if now - m.serviced < every {
                return;
            }
            m.serviced = now;
        }
        // A worker late with a widget's numbers (ask_briefly) is asked once it has answered: its service would only wait for it.
        let asked = self.control_for().and_then(|_lock| if self.process().owes()? { Ok(None) } else { self.ask(&self.header(wire::SERVICE)).map(Some) });
        let Ok(Some(mut r)) = asked else { return };
        let m = self.main();
        m.pending.clear();
        m.next = 0;
        let read = (|| -> R<(u8, bool)> {
            for _ in 0..r.u32()? {
                let mut e = Event::default();
                e.bytes.copy_from_slice(r.bytes(64)?);
                m.pending.push(e);
            }
            let reread = r.u8()?; // values the plugin's host read again; 2: it cannot tell
            Ok((reread, r.u8()? != 0))
        })();
        let Ok((reread, rescanned)) = read else { return };
        if reread == 2 {
            self.unreported.store(true, Relaxed);
        } else if reread != 0 {
            self.value_revision.fetch_add(1, Relaxed);
        }
        if m.pending.is_empty() && !rescanned && reread == 0 {
            if self.quiet.load(Relaxed) < QUIET_SERVICES {
                self.quiet.fetch_add(1, Relaxed);
            }
        } else {
            self.quiet.store(0, Relaxed);
        }
        if !rescanned {
            return;
        }
        // An info rescan (names, flags, hints) keeps the parameters and their order, which the shared block's values and the
        // index rely on. Under control: a restart reads the flags. shortcut: other changes are ignored until the plugin is
        // loaded again; a restarted worker's own info shows only after its next rescan.
        let Ok((fresh, mut blob)) = read_parameters(&mut r) else { return };
        blob.extend_from_slice(&r.data[r.at..]); // the editor it declares, for the face
        let Ok(_lock) = self.control_for() else { return };
        let c = self.ctl();
        if fresh.len() != c.params.len() || fresh.iter().zip(&c.params).any(|(a, b)| a.id != b.id) {
            return;
        }
        c.params = fresh;
        c.params_blob = blob;
        self.revision.fetch_add(1, Relaxed);
    }
    pub fn parameter_revision(&self) -> u64 {
        self.revision.load(Relaxed)
    }
    pub fn value_revision(&self) -> u64 {
        if self.unreported.load(Relaxed) {
            u64::MAX
        } else {
            self.value_revision.load(Relaxed)
        }
    }
    /// The parameters as the worker last described them (the face's copy, read again when parameter_revision moves).
    pub fn parameters_blob(&self) -> R<Vec<u8>> {
        let _lock = self.locked();
        Ok(self.ctl().params_blob.clone())
    }
    pub fn save_state(&self, directory: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        self.ask_saved(self.header(wire::SAVE_STATE), directory)
    }
    pub fn load_state(&self, directory: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        // Its declaration stays known: a re-activation's Reserve replaces it, and a load refused before one leaves the plugin
        // as it was (RFC 0025).
        self.ask_loaded(self.header(wire::LOAD_STATE), directory)?;
        self.selections[0].fetch_add(1, Release); // the state holds the values now
        self.value_revision.fetch_add(1, Relaxed);
        self.record(wire::SAVE_STATE);
        self.process().fit_limit(false)
    }
    pub fn save_snapshot(&self, directory: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        self.ask_saved(self.header(wire::SAVE_SNAPSHOT), directory)
    }
    /// A preset changes the plugin's state, so the recovery record is saved again.
    pub fn load_preset(&self, uri: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        let mut w = self.header(wire::LOAD_PRESET);
        w.str(uri);
        self.ask(&w)?;
        self.selections[0].fetch_add(1, Release);
        self.value_revision.fetch_add(1, Relaxed);
        self.record(wire::SAVE_STATE);
        Ok(())
    }
    /// Only on a host nothing plays (not yet, or no longer: RFC 0021), so the record can be saved at once.
    pub fn load_snapshot(&self, directory: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        self.ask_loaded(self.header(wire::LOAD_SNAPSHOT), directory)?;
        self.selections[0].fetch_add(1, Release);
        self.value_revision.fetch_add(1, Relaxed);
        if self.contexts != 0 {
            // The snapshot's sounds have fresh IDs.
            let c = self.ctl();
            c.ids.clear();
            c.base.clear();
            c.prepared.clear();
            c.discarded.clear();
            c.pending_beside.clear();
            self.record_due.store(false, Relaxed);
            c.selected = [u32::MAX; 16];
            for s in self.worker_contexts()? {
                let id = self.allocate(s.id);
                self.remember(&s, id);
            }
        }
        self.record(wire::SAVE_SNAPSHOT);
        self.process().fit_limit(false)
    }
    pub fn create_effect_context(&self) -> R<Box<Node>> {
        if !self.effects {
            return Err("Plugin has no native effect contexts".into());
        }
        let control = self.control_for()?;
        let p = self.process();
        p.ctl().making = Arc::as_ptr(&self.engine);
        let made = (|| {
            let r = self.ask(&self.header(wire::CREATE_EFFECT_CONTEXT))?;
            let context = Node::attach(self.owner(), r, self.engine.clone(), false, self.member.clone())?;
            Ok((p.fit_limit(false), context))
        })();
        p.ctl().making = std::ptr::null();
        drop(control); // which the context's drop takes, when its limit failed
        made.and_then(|(fits, context)| fits.map(|()| context))
    }
    pub fn effect_resources(&self) -> R<Option<oscairn_effect_resources_t>> {
        if !self.effects {
            return Ok(None);
        }
        let mut r = self.request(wire::EFFECT_RESOURCES, &[])?;
        if r.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(read_pod(&mut r)?))
    }
    /// What the worker said the plugin declared as it last activated (reserve), or asked of it once after an operation that
    /// may have activated it, then kept.
    pub fn declared_memory(&self) -> R<Option<oscairn_memory_t>> {
        let _lock = self.control_for()?;
        self.declared_locked()
    }
    /// Under control.
    pub(super) fn declared_locked(&self) -> R<Option<oscairn_memory_t>> {
        let c = self.ctl();
        if c.declared.is_none() {
            let mut r = self.ask(&self.header(wire::MEMORY))?;
            let m = if r.u8()? != 0 { Some(read_pod(&mut r)?) } else { None };
            c.declared = Some(m);
        }
        Ok(c.declared.flatten())
    }
    /// The declaration as known without asking the worker; None where it is not. Under control.
    pub(super) fn known_declaration(&self) -> Option<Option<oscairn_memory_t>> {
        self.ctl().declared
    }
    /// Under control; an estimate counts the sounds it has.
    pub(super) fn declare(&self, m: Option<oscairn_memory_t>) {
        let c = self.ctl();
        c.declared = Some(m);
        c.grown = 0;
    }
    pub(super) fn grown(&self) -> u32 {
        self.ctl().grown
    }
    pub(super) fn forget(&self) {
        self.ctl().declared = None;
    }
    pub fn set_memory_room(&self, bytes: u64) -> R<()> {
        self.request(wire::SET_MEMORY_ROOM, &Writer(Vec::new()).u64(bytes).0).map(|_| ())
    }
    pub fn set_active_outputs(&self, ports: u64) {
        let _lock = self.locked();
        self.ctl().active_outputs = Some(ports);
        if !self.process().failed.load(SeqCst) {
            let mut w = self.header(wire::ACTIVE_OUTPUTS);
            w.u64(ports);
            let _ = self.ask(&w); // a worker down is told as it restarts (restore)
        }
    }
    pub fn sound_contexts(&self) -> R<Vec<oscairn_sound_context_info_t>> {
        if self.contexts == 0 {
            return Ok(Vec::new());
        }
        let _lock = self.control_for()?;
        let c = self.ctl();
        let mut result = Vec::new();
        for mut s in self.worker_contexts()? {
            if let Some((engine, _)) = c.ids.iter().find(|(_, w)| **w == s.id) {
                s.id = *engine;
                result.push(s);
            }
        }
        Ok(result)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &self,
        name: &[u8],
        values: &[oscairn_sound_parameter_t],
        state: &[u8],
        preset: &[u8],
        sfz: &[u8],
        library: &[u8],
        directory: &[u8],
    ) -> R<u32> {
        let _lock = self.control_for()?;
        let c = self.ctl();
        c.prepared.push(Prepared {
            id: 0,
            name: name.into(),
            values: values.iter().map(|v| oscairn_sound_parameter_t { id: v.id, value: v.value }).collect(),
            state: state.into(),
            preset: preset.into(),
            sfz: sfz.into(),
            library: library.into(),
            directory: directory.into(),
        });
        let at = c.prepared.len() - 1;
        let worker = self.prepare(at);
        let worker = match worker {
            Ok(w) if self.contexts != 0 && w != CLAP_INVALID_ID => w,
            other => {
                c.prepared.pop();
                return other;
            }
        };
        let id = self.allocate(worker);
        c.ids.insert(id, worker);
        self.publish_ids();
        c.prepared[at].id = id;
        Ok(id)
    }
    pub fn select_sound(&self, id: u32, channel: i16) -> R<bool> {
        let _lock = self.control_for()?;
        let c = self.ctl();
        let worker = c.ids.get(&id).copied();
        if self.contexts != 0 && worker.is_none() {
            if !(-1..=15).contains(&channel) {
                return Err(Error::Invalid("Invalid sound channel".into()));
            }
            return Ok(false);
        }
        let mut w = self.header(wire::SELECT_SOUND);
        w.u32(if self.contexts != 0 { worker.unwrap_or(id) } else { id }).u32(channel as i32 as u32);
        if self.ask(&w)?.u8()? == 0 {
            return Ok(false);
        }
        if channel < 0 {
            c.selected = [id; 16];
        } else {
            c.selected[channel as usize] = id;
        }
        self.selections[(channel + 1) as usize].fetch_add(1, Release); // what was sent to the channel was for its old sound
        Ok(true)
    }
    pub fn discard_sound(&self, id: u32, cut_tail: bool) -> R<bool> {
        let _lock = self.control_for()?;
        let c = self.ctl();
        let worker = c.ids.get(&id).copied();
        if self.contexts != 0 && worker.is_none() {
            return Ok(false);
        }
        let mut w = self.header(wire::DISCARD_SOUND);
        w.u32(if self.contexts != 0 { worker.unwrap_or(id) } else { id }).u8(u8::from(cut_tail));
        if self.ask(&w)?.u8()? == 0 {
            return Ok(false);
        }
        if self.contexts != 0 && c.grown != 0 {
            c.grown -= 1;
            self.process().fit_limit(false)?;
        }
        c.ids.remove(&id);
        self.publish_ids();
        // One the recovery record holds is discarded again after a restart; one from before a snapshot prepared beside became
        // the record is not in it.
        let before = c.prepared.len();
        c.prepared.retain(|p| p.id != id);
        if c.prepared.len() == before && c.base.contains(&id) {
            c.discarded.push(id);
        }
        for b in &mut c.pending_beside {
            if b.ids.contains(&id) {
                b.gone.push(id);
            }
        }
        Ok(true)
    }
    pub fn save_sound(&self, id: u32, directory: &[u8]) -> R<()> {
        let none = || Error::Invalid("no such sound to save on its own".into());
        if !self.saves_sounds {
            return Err(none());
        }
        let _lock = self.locked();
        let worker = *self.ctl().ids.get(&id).ok_or_else(none)?;
        if self.process().failed.load(SeqCst) {
            return Err(self.process().failure().into());
        }
        let mut w = self.header(wire::SAVE_SOUND);
        w.u32(worker);
        self.ask_saved(w, directory)
    }
    pub fn sound_values(&self, id: u32) -> R<Vec<oscairn_sound_parameter_t>> {
        if !self.saves_sounds {
            return Ok(Vec::new());
        }
        let _lock = self.locked();
        let Some(&worker) = self.ctl().ids.get(&id) else { return Ok(Vec::new()) };
        if self.process().failed.load(SeqCst) {
            return Err(self.process().failure().into());
        }
        let mut w = self.header(wire::SOUND_VALUES);
        w.u32(worker);
        let mut r = self.ask(&w)?;
        let n = r.count(12)?;
        let mut values = Vec::new();
        for _ in 0..n {
            values.push(oscairn_sound_parameter_t { id: r.u32()?, value: r.f64()? });
        }
        Ok(values)
    }
    pub fn choke_retiring(&self) -> R<bool> {
        let _lock = self.control_for()?;
        Ok(self.ring_out && self.ask(&self.header(wire::CHOKE_RETIRING))?.u8()? != 0)
    }
    pub fn prepare_snapshot(&self, directory: &[u8]) -> R<[u32; 16]> {
        let _lock = self.control_for()?;
        let c = self.ctl();
        let before: BTreeSet<u32> = self.worker_contexts()?.iter().map(|c| c.id).collect();
        // How many sounds the snapshot holds is the plugin's to read: room for every free context until it says.
        let free = self.contexts.wrapping_sub(before.len() as u32);
        let mut r = self.growing(free, || self.ask_loaded(self.header(wire::PREPARE_SNAPSHOT), directory))?;
        self.value_revision.fetch_add(1, Relaxed); // the worker published values after it
        let mut worker = [0u32; 16];
        for id in &mut worker {
            *id = r.u32()?;
        }
        // The new sounds in the order a load of the snapshot lists them, its slots': their IDs ascend.
        let mut fresh: Vec<u32> = self.worker_contexts()?.iter().map(|c| c.id).filter(|id| !before.contains(id)).collect();
        c.grown = c.grown.wrapping_sub(free).wrapping_add(fresh.len() as u32);
        self.process().fit_limit(false)?;
        fresh.sort_unstable();
        let mut engine = BTreeMap::new();
        for w in &fresh {
            let id = self.allocate(*w);
            c.ids.insert(id, *w);
            engine.insert(*w, id);
        }
        self.publish_ids();
        let mut selected = [0u32; 16];
        for ch in 0..16 {
            selected[ch] = *engine.get(&worker[ch]).ok_or("the worker's prepared snapshot selects a sound it did not prepare")?;
        }
        // The recovery record becomes the whole instance as it is now, saved only while the plugin sleeps (record_asleep);
        // until then a restart prepares this snapshot again on the old record (restore).
        c.pending_beside.push(Beside { directory: directory.into(), ids: fresh.iter().map(|w| engine[w]).collect(), gone: Vec::new() });
        self.record_due.store(true, Relaxed);
        self.record_asleep();
        Ok(selected)
    }
    /// The deferred recovery record of the snapshots prepared beside, saved once the plugin sleeps (nothing sounds in it,
    /// nothing renders). Under control.
    fn record_asleep(&self) {
        let c = self.ctl();
        if c.pending_beside.is_empty() || self.process().failed.load(SeqCst) || self.shared().asleep.load(Acquire) == 0 {
            return;
        }
        // No block handed from here (start), none in flight: the save never meets a block.
        self.saving.store(true, SeqCst);
        struct Saving<'a>(&'a AtomicBool);
        impl Drop for Saving<'_> {
            fn drop(&mut self) {
                self.0.store(false, SeqCst);
            }
        }
        let _saving = Saving(&self.saving);
        let until = sys::steady_ns() + 50_000_000;
        while self.busy.load(SeqCst) {
            if sys::steady_ns() > until {
                return;
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        if self.shared().asleep.load(Acquire) == 0 {
            return; // woken by a block that came meanwhile
        }
        let was = c.record.clone();
        self.record(wire::SAVE_SNAPSHOT);
        if c.record == was {
            return;
        }
        c.base.clear();
        c.prepared.clear();
        c.discarded.clear();
        c.pending_beside.clear();
        self.record_due.store(false, Relaxed);
        if let Ok(present) = self.worker_contexts() {
            for s in present {
                if let Some((engine, _)) = c.ids.iter().find(|(_, w)| **w == s.id) {
                    c.base.push(*engine);
                }
            }
        }
        c.beside_record = true;
    }
    pub fn set_assets(&self, assets: Option<oscairn_clap_host::oscairn_clap_assets>) {
        self.owner().set_assets(assets);
    }
    /// The plugin's asset references: library, path, sha256 and whether optional, each.
    pub fn asset_dependencies(&self) -> R<Vec<AssetReference>> {
        let mut r = self.request(wire::ASSET_DEPENDENCIES, &[])?;
        let n = r.count(13)?;
        let mut refs = Vec::new();
        for _ in 0..n {
            refs.push((r.raw()?, r.raw()?, r.raw()?, r.u8()? != 0));
        }
        Ok(refs)
    }
    pub fn has_item_choice(&self) -> bool {
        self.request(wire::HAS_ITEM_CHOICE, &[]).and_then(|mut r| Ok(r.u8()? != 0)).unwrap_or(false)
    }
    /// oscairn.item-choice/draft-1's set_item (RFC 0052), forwarded as one exchange with the worker's main thread.
    #[allow(clippy::unnecessary_cast)] // c_char is u8 on some targets
    pub fn set_item(&self, picker: &[u8], type_: &[u8], item: Option<&oscairn_clap_sys::oscairn_item_t>) -> R<()> {
        let _lock = self.control_for()?;
        let mut w = self.header(wire::SET_ITEM);
        w.str(picker).str(type_).u8(u8::from(item.is_some()));
        if let Some(it) = item {
            let field = |s: &[std::ffi::c_char]| -> Vec<u8> { s.iter().take_while(|&&c| c != 0).map(|&c| c.to_ne_bytes()[0]).collect() };
            for f in [&it.type_[..], &it.id[..], &it.name[..], &it.sha256[..], &it.library[..], &it.path[..]] {
                w.str(&field(f));
            }
            w.u32(it.version);
        }
        self.ask(&w)?;
        self.record(wire::SAVE_STATE);
        Ok(())
    }
    /// oscairn.item-choice/draft-1's get_item (RFC 0052): None for the built-in choice or an unknown picker.
    pub fn get_item(&self, picker: &[u8]) -> R<Option<(Vec<u8>, Vec<u8>)>> {
        let mut r = self.request(wire::GET_ITEM, &Writer(Vec::new()).str(picker).0)?;
        if r.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some((r.raw()?, r.raw()?)))
    }
    /// A feed of oscairn.widget-data (RFC 0051). The worker's numbers are checked as the plugin's are: no more than a feed holds,
    /// each finite. None: no such feed, or no answer within FEED_WAIT_MS.
    pub fn widget_feed(&self, name: &[u8], known: Option<u32>) -> R<Option<oscairn_clap_host::FeedValues>> {
        let _lock = self.control_for()?;
        let mut w = self.header(wire::WIDGET_FEED);
        w.str(name).u8(u8::from(known.is_some()));
        if let Some(k) = known {
            w.u32(k);
        }
        let Some(mut r) = self.process().ask_briefly(&w.0, FEED_WAIT_MS)? else { return Ok(None) };
        let kind = r.u8()?;
        if kind == 0 {
            return Ok(None);
        }
        let revision = r.u32()?;
        if kind == 1 {
            return Ok(Some((revision, None)));
        }
        let n = r.count(4)?;
        if n > oscairn_clap_sys::OSCAIRN_WIDGET_DATA_MAX_LENGTH {
            return Err("Worker sent too many numbers".into());
        }
        let number = |b: &[u8]| b.try_into().ok().map(f32::from_ne_bytes).filter(|v| v.is_finite()).unwrap_or(0.);
        Ok(Some((revision, Some(r.bytes(n as usize * 4)?.chunks_exact(4).map(number).collect()))))
    }
    /// oscairn.ui-channel (RFC 0048): the channels and their counters, checked as the plugin's are. None: no answer within
    /// FEED_WAIT_MS.
    pub fn ui_channels(&self) -> R<Option<Vec<oscairn_clap_host::ui_channel::ChannelStatus>>> {
        let _lock = self.control_for()?;
        let Some(mut r) = self.process().ask_briefly(&self.header(wire::UI_CHANNELS).0, FEED_WAIT_MS)? else { return Ok(None) };
        let n = r.count(1)?;
        if n > oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_CHANNELS {
            return Err("Worker sent too many channels".into());
        }
        (0..n)
            .map(|_| {
                let (name, flags) = (r.str()?, r.u8()?);
                let (max_size, max_rate) = (r.u32()?, r.u32()?);
                if max_size > oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_SIZE || max_rate > oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_RATE {
                    return Err("Worker sent a channel past the limits".into());
                }
                let (to_ui, queue, floats) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
                Ok(oscairn_clap_host::ui_channel::ChannelStatus { name, to_ui, queue, floats, max_size, max_rate, written: r.u64()?, dropped: r.u64()?, delivered: r.u64()? })
            })
            .collect::<R<_>>()
            .map(Some)
    }
    /// What a UI is given from a channel to it now: no more messages than a queue holds, none longer than a channel takes. None:
    /// no such channel, or no answer within FEED_WAIT_MS.
    pub fn ui_read(&self, name: &[u8]) -> R<Option<oscairn_clap_host::ui_channel::Messages>> {
        let _lock = self.control_for()?;
        let mut w = self.header(wire::UI_READ);
        w.str(name);
        let Some(mut r) = self.process().ask_briefly(&w.0, FEED_WAIT_MS)? else { return Ok(None) };
        if r.u8()? == 0 {
            return Ok(None);
        }
        let floats = r.u8()? != 0;
        let n = r.count(4)?;
        if n > oscairn_clap_sys::OSCAIRN_UI_CHANNEL_QUEUE_LENGTH {
            return Err("Worker sent too many messages".into());
        }
        let messages: Vec<Vec<u8>> = (0..n).map(|_| r.raw()).collect::<Result<_, _>>()?;
        if messages.iter().any(|m| m.len() > oscairn_clap_sys::OSCAIRN_UI_CHANNEL_MAX_SIZE as usize) {
            return Err("Worker sent a message too long".into());
        }
        Ok(Some((floats, messages)))
    }
    /// A UI's message to the plugin. Err(Some): the worker refused it, with why.
    pub fn ui_send(&self, name: &[u8], data: &[u8]) -> R<Result<(), String>> {
        let _lock = self.control_for()?;
        let mut w = self.header(wire::UI_SEND);
        w.str(name).str(data);
        let Some(mut r) = self.process().ask_briefly(&w.0, FEED_WAIT_MS)? else {
            return Err("Worker timed out answering ui.send".into());
        };
        Ok(if r.u8()? == 0 { Ok(()) } else { Err(r.str()?) })
    }
    pub fn show_window(&self, show: bool, title: &[u8]) -> R<()> {
        let _lock = self.control_for()?;
        let c = self.ctl();
        c.window_title.clear();
        let mut w = self.header(wire::WINDOW);
        w.u8(u8::from(show)).str(title);
        self.ask(&w)?;
        if show {
            c.window_title = if title.is_empty() { self.name.clone() } else { title.into() };
        }
        Ok(())
    }
    pub fn reset(&self) -> R<bool> {
        let done = self.request(wire::RESET, &[])?.u8()? != 0;
        self.controls_reset.fetch_or(done, Release);
        Ok(done)
    }
    /// Every node of the worker is reconfigured by its own call, each setting the worker's rate.
    pub fn reconfigure(&self, rate: f64, frames: u32) -> R<()> {
        if frames != self.owner().frames {
            return Err(Error::Invalid("A plugin worker keeps its block size".into()));
            // its shared block's
        }
        {
            let _lock = self.locked();
            self.owner().set_rate(rate); // first, so a worker restarting meanwhile loads at it
        }
        // SAFETY: our shared block; the worker reads the rate only as it reconfigures.
        unsafe { (*self.shared).sampleRate = rate };
        let fade = (rate * 0.01) as u32;
        let a = self.audio();
        a.fade_frames = fade;
        a.faded = fade;
        self.request(wire::RECONFIGURE, &Writer(Vec::new()).f64(rate).0).map(|_| ())
    }
    /// Offline rendering, its blocks waited for as long as they take, or real time, from the next block on; the plugin told
    /// (clap.render). Its worker's other nodes keep theirs. Between blocks.
    pub fn set_offline(&self, offline: bool) -> R<()> {
        self.offline.store(offline, SeqCst);
        let rate = self.owner().rate();
        self.request(wire::RECONFIGURE, &Writer(Vec::new()).f64(rate).u8(u8::from(offline)).0).map(|_| ())
    }
    pub fn offline(&self) -> bool {
        self.offline.load(Relaxed)
    }
    /// Its share of the CPU time of this worker and those it replaced, as the supervisor last read it.
    pub fn cpu_seconds(&self) -> f64 {
        let p = self.owner();
        (f64::from_bits(p.cpu_before.load(SeqCst)) + f64::from_bits(p.cpu.load(SeqCst))) / sharing(&p) as f64
    }
    /// Its share of the worker's memory as the supervisor last read it, the measure its limit applies to.
    pub fn resident_bytes(&self) -> u64 {
        let p = self.owner();
        let bytes = p.memory.load(SeqCst);
        if bytes == 0 {
            return self.resident.load(SeqCst); // restarting: the last reading stands
        }
        let share = bytes / sharing(&p) as u64;
        self.resident.store(share, SeqCst);
        share
    }
    pub fn worker_pid(&self) -> i64 {
        let p = self.owner();
        let _control = p.lock_control();
        if p.reaped.load(SeqCst) {
            0
        } else {
            i64::from(p.pid.load(SeqCst))
        }
    }
    pub fn parameter_value(&self, id: u32) -> f64 {
        self.index.get(&id).map_or(0.0, |i| f64::from_bits(self.shared().parameterValues[*i as usize].load(Relaxed)))
    }
    pub fn parameter_text(&self, id: u32, value: f64) -> R<Vec<u8>> {
        Ok(self.request(wire::PARAMETER_TEXT, &Writer(Vec::new()).u32(id).f64(value).0)?.raw()?)
    }
    pub fn set_parameter(&self, id: u32, value: f64) -> bool {
        self.request(wire::SET_PARAMETER, &Writer(Vec::new()).u32(id).f64(value).0).and_then(|mut r| Ok(r.u8()? != 0)).unwrap_or(false)
    }
    pub fn send_event(&self, e: &Event) -> bool {
        self.request(wire::EVENT, &e.bytes).and_then(|mut r| Ok(r.u8()? != 0)).unwrap_or(false)
    }
    pub fn parameter_gesture(&self, id: u32, begin: bool) -> bool {
        self.request(wire::GESTURE, &Writer(Vec::new()).u32(id).u8(u8::from(begin)).0).and_then(|mut r| Ok(r.u8()? != 0)).unwrap_or(false)
    }
    pub fn pop_output(&self) -> Option<Event> {
        let m = self.main();
        let e = m.pending.get(m.next).copied()?;
        m.next += 1;
        Some(e)
    }

    /// The worker's sound contexts with its own IDs, in slot order. Under control.
    fn worker_contexts(&self) -> R<Vec<oscairn_sound_context_info_t>> {
        let mut r = self.ask(&self.header(wire::SOUND_CONTEXTS))?;
        let n = r.count(size_of::<oscairn_sound_context_info_t>())?;
        (0..n).map(|_| read_pod(&mut r)).collect()
    }
    /// The prepared sound at `at` asked of the worker: the worker's ID for it. Under control.
    fn prepare(&self, at: usize) -> R<u32> {
        let p = &self.ctl().prepared[at];
        let mut w = self.header(wire::PREPARE_SOUND);
        w.str(&p.name).u32(p.values.len() as u32);
        for v in &p.values {
            w.u32(v.id).f64(v.value);
        }
        w.str(&p.state).str(&p.preset).str(&p.sfz).str(&p.library).str(&p.directory);
        self.value_revision.fetch_add(1, Relaxed); // the worker publishes values after it
        if self.contexts == 0 {
            return Ok(self.ask(&w)?.u32()?);
        }
        let id = self.growing(1, || self.ask(&w))?.u32()?;
        if id == CLAP_INVALID_ID {
            self.ctl().grown = self.ctl().grown.wrapping_sub(1);
        }
        self.process().fit_limit(false)?;
        Ok(id)
    }
    /// RFC 0025: a sound context prepared on the running engine costs the context bytes the plugin declared, so its worker's
    /// limit is raised for `most` more before the plugin allocates; the caller counts those it made and refits. Under control.
    fn growing(&self, most: u32, prepare: impl FnOnce() -> R<Reader>) -> R<Reader> {
        let c = self.ctl();
        c.grown = c.grown.wrapping_add(most);
        let r = self.process().raise().and_then(|()| prepare());
        if r.is_err() {
            c.grown = c.grown.wrapping_sub(most);
            let _ = self.process().fit_limit(false);
        }
        r
    }
    /// Engine sound IDs: the worker's own until a restart, then new ones; never reused.
    fn allocate(&self, worker: u32) -> u32 {
        let c = self.ctl();
        let id = if c.fresh { c.next_id } else { worker };
        c.next_id = c.next_id.max(id.wrapping_add(1));
        id
    }
    fn remember(&self, s: &oscairn_sound_context_info_t, id: u32) {
        let c = self.ctl();
        c.ids.insert(id, s.id);
        c.base.push(id);
        c.next_id = c.next_id.max(id.wrapping_add(1));
        for ch in 0..16 {
            if s.selected_channels & (1 << ch) != 0 {
                c.selected[ch] = id;
            }
        }
    }
    /// The recovery record, saved by the engine each time state or a snapshot is loaded. If a save fails, the previous record
    /// stays. Under control.
    fn record(&self, save: u8) {
        if save == wire::SAVE_STATE && !self.state {
            return;
        }
        let p = self.process();
        let pc = p.ctl();
        pc.saves += 1;
        let next = p.records.join(pc.saves.to_string());
        let mut w = self.header(save);
        w.str(path_bytes(&next));
        if self.ask(&w).is_err() {
            return;
        }
        let c = self.ctl();
        if !c.record.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&c.record);
        }
        c.record = next;
        c.snapshot_record = save == wire::SAVE_SNAPSHOT;
        c.beside_record = false;
    }
    /// The ids for the audio thread, under a count that is odd while it changes. Under control.
    fn publish_ids(&self) {
        self.id_version.fetch_add(1, Relaxed);
        std::sync::atomic::fence(Release);
        let mut n = 0;
        for (engine, worker) in &self.ctl().ids {
            if n < MAX_IDS {
                self.id_table[n].store(u64::from(*engine) << 32 | u64::from(*worker), Relaxed);
                n += 1;
            }
        }
        self.id_count.store(n as u32, Relaxed);
        self.id_version.fetch_add(1, Release);
    }
}

/// The nodes on worker p, under its nodes lock: p read once, as move_to may point this node at another worker meanwhile.
fn sharing(p: &Process) -> usize {
    lock(&p.nodes).len().max(1)
}
#[cfg(target_os = "linux")]
fn path_of(bytes: &[u8]) -> &std::path::Path {
    std::path::Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes))
}
#[cfg(target_os = "linux")]
fn state_error(e: oscairn_clap_host::Failure) -> Error {
    if e.kind == oscairn_clap_host::INVALID_ARGUMENT {
        Error::Invalid(e.message)
    } else {
        Error::Runtime(e.message)
    }
}
/// A path's bytes, as std::filesystem::path::string() gives them.
pub(super) fn path_bytes(p: &std::path::Path) -> &[u8] {
    p.as_os_str().as_encoded_bytes()
}

impl Drop for Node {
    fn drop(&mut self) {
        if self.attached.load(SeqCst) {
            let _control = self.locked();
            self.process().disown(self);
            if !self.process().failed.load(SeqCst) && self.process().socket() != super::NO_SOCKET {
                let _ = self.ask(&self.header(wire::DESTROY_NODE));
            }
        }
        self.release();
    }
}

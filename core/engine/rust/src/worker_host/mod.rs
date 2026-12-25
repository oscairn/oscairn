// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine side of plugin workers (RFC 0010; #23 stage 2): WorkerHost.cpp in Rust. A Process is one worker process
//! (worker/, the Rust worker). It hosts one plugin, or in a plugin host (RFC 0045) several, and the native effect contexts
//! created from each, which share its engine; each of those is a Node, a graph node with its own shared block for audio and
//! events. Control calls travel over the worker's socket. A failed worker is restarted, and each node gets back its state,
//! prepared sounds and parameter values.
//!
//! Fields documented "under control" are read and written only while the process's control lock is held, as in the C++;
//! "audio thread" ones only by the thread rendering the node. They sit in UnsafeCells, the lock they are under said where
//! they are declared, so the code keeps the C++'s shape.
#![allow(clippy::undocumented_unsafe_blocks)] // the engine's boundary with worker processes, as worker/: each unsafe use says why
mod audio;
pub mod face;
pub(crate) use audio::GroupRoute;
mod node;
#[cfg(unix)]
pub(crate) mod os;
#[cfg(windows)]
#[path = "os_windows.rs"]
mod os;
#[cfg(feature = "transcript")]
mod transcript;

use crate::bindings::oscairn_worker_doorbell as Doorbell;
use crate::worker::sys::{self, Socket};
use crate::worker::wire::{self, Reader, Writer};
use node::Node;
use oscairn_clap_sys::oscairn_memory_t;
use std::cell::{Cell, UnsafeCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::hash::{BuildHasher, Hasher};
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use crate::worker::tsan;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::time::Duration;

// The transcript recorder's calls, nothing without the feature (the engine records nothing; a block's record, a lock and a
// file write on the audio thread, exists only in the build of the recording tests).
macro_rules! record {
    ($($call:tt)*) => {
        #[cfg(feature = "transcript")]
        {
            crate::worker_host::transcript::$($call)*;
        }
    };
}
pub(crate) use record;

/// Where a CLAP plugin runs (`plugin_host.h`'s `Placement`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlacementMode {
    Engine,
    #[default]
    Worker,
}

/// Worker placement policy (`plugin_host.h`'s `PlacementPolicy`, RFC 0010 / RFC 0045).
/// When `worker` is empty, every plugin stays in the engine process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacementPolicy {
    pub worker: String,
    pub standard: PlacementMode,
    pub plugins: BTreeMap<String, PlacementMode>,
    pub memory_limit: u64,
    pub scan: String,
    pub hosts: u32,
    pub chain: bool,
    pub own_host: std::collections::BTreeSet<String>,
    /// With `chain`: the instruments of one plugin that use the same sample libraries or samples go to one worker, whichever Session
    /// loads them, so that its cache holds the samples once (a DAW's instances, #303).
    pub share_samples: bool,
}

impl Default for PlacementPolicy {
    fn default() -> Self {
        Self {
            worker: String::new(),
            standard: PlacementMode::Worker,
            plugins: BTreeMap::new(),
            memory_limit: 4u64 << 30,
            scan: String::new(),
            hosts: 0,
            chain: false,
            own_host: std::collections::BTreeSet::new(),
            share_samples: false,
        }
    }
}

impl PlacementPolicy {
    /// Reads the same defaults as C++ `placementPolicy()` (`OSCAIRN_PLUGIN_WORKER`, `OSCAIRN_WORKER_MEMORY_MB`,
    /// `OSCAIRN_PLUGIN_SCAN`, `OSCAIRN_PLUGIN_HOSTS`, `OSCAIRN_OWN_HOST`, `OSCAIRN_WORKERS`).
    pub fn from_env() -> Self {
        let mut p = Self::default();
        if let Ok(v) = std::env::var("OSCAIRN_PLUGIN_WORKER") {
            p.worker = v;
        }
        if let Ok(v) = std::env::var("OSCAIRN_WORKER_MEMORY_MB") {
            // plugin_host.cpp's: digits only, else a note and the limit kept.
            match v.parse::<u64>() {
                Ok(mb) if v.starts_with(|c: char| c.is_ascii_digit()) => p.memory_limit = mb << 20,
                _ => eprintln!("oscairn: OSCAIRN_WORKER_MEMORY_MB={v} is not a whole number of megabytes, ignored (the limit stays {})", p.memory_limit >> 20),
            }
        }
        if let Ok(v) = std::env::var("OSCAIRN_PLUGIN_SCAN") {
            p.scan = v;
        }
        if let Some(n) = std::env::var("OSCAIRN_PLUGIN_HOSTS").ok().and_then(|v| v.parse::<u32>().ok()).filter(|n| *n <= 64) {
            p.hosts = n;
        }
        match std::env::var("OSCAIRN_WORKERS").as_deref() {
            Ok("") | Err(_) => {}
            Ok("plugin") => p.hosts = 0,
            Ok("chain") => {
                p.hosts = 0;
                p.chain = true;
            }
            Ok("pool") => {
                if p.hosts == 0 {
                    p.hosts = 3;
                }
            }
            Ok(other) => eprintln!("oscairn: OSCAIRN_WORKERS={other} is not plugin, chain or pool, ignored"),
        }
        if let Ok(v) = std::env::var("OSCAIRN_OWN_HOST") {
            for entry in v.split(',').filter(|s| !s.is_empty()) {
                p.own_host.insert(entry.to_owned());
            }
        }
        p
    }

    /// Whether a CLAP plugin with `plugin_id` is placed in a worker under this policy.
    pub fn uses_worker(&self, format: &str, plugin_id: &str) -> bool {
        if format != "clap" || self.worker.is_empty() {
            return false;
        }
        self.plugins.get(plugin_id).copied().unwrap_or(self.standard) == PlacementMode::Worker
    }

    /// Whether `plugin_id` matches an entry in `own_host`: the ID, or a publisher (an entry ending in ".*", every ID
    /// starting with what comes before its "*"), as loadPluginInWorker reads it.
    pub fn is_own_host(&self, plugin_id: &str) -> bool {
        self.own_host.contains(plugin_id)
            || self.own_host.iter().any(|o| o.len() > 2 && o.ends_with(".*") && o.strip_suffix('*').is_some_and(|p| plugin_id.starts_with(p)))
    }
}

/// A failure, as the C++ threw it: std::invalid_argument, or std::runtime_error.
#[derive(Debug, Clone)]
pub enum Error {
    Runtime(String),
    Invalid(String),
}
impl Error {
    pub fn text(&self) -> &str {
        match self {
            Error::Runtime(t) | Error::Invalid(t) => t,
        }
    }
}
impl From<String> for Error {
    fn from(text: String) -> Error {
        Error::Runtime(text)
    }
}
impl From<&str> for Error {
    fn from(text: &str) -> Error {
        Error::Runtime(text.into())
    }
}
pub type R<T> = Result<T, Error>;
fn lock<T>(m: &Mutex<T>) -> Held<'_, T> {
    let guard = m.lock().unwrap_or_else(|e| e.into_inner());
    tsan::acquire(m);
    Held { mutex: m, guard: Some(guard) }
}
/// A lock held, told to ThreadSanitizer (worker::tsan, only in its build): Rust's Mutex is not instrumented on Linux (a
/// futex), so what one thread hands another under a lock (a restarted worker's socket and failure, the crashed set) reads
/// to it as a race.
pub struct Held<'a, T> {
    mutex: &'a Mutex<T>,
    guard: Option<MutexGuard<'a, T>>,
}
impl<T> Held<'_, T> {
    /// Condvar::wait_timeout through the lock: let go (told) while it waits, taken again (told) after.
    fn wait_timeout(mut self, cv: &Condvar, timeout: Duration) -> Self {
        let guard = self.guard.take().expect("held");
        tsan::release(self.mutex);
        self.guard = Some(cv.wait_timeout(guard, timeout).map_or_else(|e| e.into_inner().0, |r| r.0));
        tsan::acquire(self.mutex);
        self
    }
}
impl<T> Deref for Held<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.guard.as_ref().expect("held")
    }
}
impl<T> DerefMut for Held<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.guard.as_mut().expect("held")
    }
}
impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        if self.guard.is_some() {
            tsan::release(self.mutex);
        }
    }
}
/// A worker's name in the logs, shared with the thread that reads its output; the last of them frees it, which is told to
/// ThreadSanitizer too (an Arc's count is not instrumented either).
struct LogName(Mutex<String>);
impl Drop for LogName {
    fn drop(&mut self) {
        tsan::acquire(&self.0);
    }
}
fn f64_of(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Relaxed))
}

/// No socket: -1 on POSIX, INVALID_SOCKET on Windows.
pub(crate) const NO_SOCKET: Socket = !0;
const TIMEOUT: &str = "Plugin worker did not answer in time"; // worker/sys.rs's read_all, on SO_RCVTIMEO
const MAX_ASKED: u32 = 1 << 16; // a worker's requests (memory, assets) while it serves one of the engine's: a load of a
                                // large multisample resolves some thousands

pub(crate) static REQUESTS: AtomicU64 = AtomicU64::new(0); // the requests made to any worker (workerRequests)
pub(crate) static FAILURES: AtomicU64 = AtomicU64::new(0); // worker processes failed (workerFailures)
thread_local! {
    /// ReplyBound's, on this thread, in milliseconds; 0: the reply timeout alone.
    pub(crate) static REPLY_STALL: Cell<u64> = const { Cell::new(0) };
}
/// OSCAIRN_WORKER_REST (realtime.h's workerRest), read once: "0" calls every worker every block; which of the others may
/// rest, the graph says.
static WORKER_REST: LazyLock<bool> = LazyLock::new(|| std::env::var("OSCAIRN_WORKER_REST").map_or(true, |v| v != "0"));
pub(crate) static SERVICE_INTERVAL: AtomicI64 = AtomicI64::new(0);
/// OSCAIRN_WORKER_SERVICE_MS, 0 to 1000, in place of the session's interval; -1: none.
static FIXED_SERVICE: LazyLock<i64> = LazyLock::new(|| match std::env::var("OSCAIRN_WORKER_SERVICE_MS") {
    Ok(v) => v.parse::<i64>().ok().filter(|n| (0..=1000).contains(n)).unwrap_or(-1),
    Err(_) => -1,
});
pub(crate) fn service_interval_ms() -> i64 {
    if *FIXED_SERVICE >= 0 {
        *FIXED_SERVICE
    } else {
        SERVICE_INTERVAL.load(Relaxed)
    }
}

/// What the face (face.rs) lends the host: a node's WorkerTiming, its counters (only in
/// the engine-cost-budget build of the face), and the answer to a worker's asset request from an AssetResolver.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Calls {
    pub record: Option<unsafe extern "C" fn(timing: *mut c_void, which: u32, ns: i64, at: i64, cpu: i64)>,
    pub warm_up: Option<unsafe extern "C" fn(timing: *mut c_void)>,
    pub count: Option<unsafe extern "C" fn(timing: *mut c_void, which: u32, n: u64)>,
    pub answer: Option<
        unsafe extern "C" fn(
            assets: *mut c_void,
            user: u32,
            request: *const u8,
            size: usize,
            keep: unsafe extern "C" fn(*mut c_void, *const u8, usize),
            to: *mut c_void,
        ),
    >,
}
pub(crate) static CALLS: Mutex<Option<Calls>> = Mutex::new(None);
static CALLS_SET: AtomicPtr<Calls> = AtomicPtr::new(std::ptr::null_mut());
/// The control layer's list of library items (oscairn_clap_assets' items and items_context), for a worker's item_count.
#[derive(Clone, Copy)]
pub struct Items(pub Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char, u32, *mut oscairn_clap_sys::oscairn_item_t, u32) -> u32>, pub *mut c_void);
// SAFETY: the control layer's call answers from any thread, its context alive while plugins are.
unsafe impl Send for Items {}
/// The face's calls, for the audio thread: set once, before the first node, never freed.
pub(crate) fn calls() -> Option<&'static Calls> {
    // SAFETY: a leaked Box, set once and never changed after.
    unsafe { CALLS_SET.load(Acquire).as_ref() }
}
pub(crate) fn set_calls(c: Calls) {
    let mut held = lock(&CALLS);
    if held.is_none() {
        *held = Some(c);
        CALLS_SET.store(Box::into_raw(Box::new(c)), Release);
    }
}

/// realtime.h's workerAllowance: half the block's period, or a whole number of microseconds above 0 (at most a minute).
fn worker_allowance(frames: u32, rate: f64, override_us: Option<&str>) -> i64 {
    if let Some(us) = override_us.and_then(|v| v.parse::<i64>().ok()).filter(|us| (1..=60_000_000).contains(us)) {
        return us * 1000;
    }
    (0.5e9 * f64::from(frames) / rate) as i64
}
/// OSCAIRN_WORKER_SPIN_US as spinWindow reads it: whole microseconds above 0, at most a second; else none.
fn spin_us(v: Option<&str>) -> i64 {
    v.and_then(|v| v.parse::<i64>().ok()).filter(|us| (1..=1_000_000).contains(us)).unwrap_or(0)
}

/// The spin window in nanoseconds: `us` microseconds held to half the allowance; none for 0.
fn spin_ns(us: i64, allowance: i64) -> i64 {
    if us > 0 {
        (us * 1000).min(allowance / 2)
    } else {
        0
    }
}

/// A plugin loaded into a worker and the effect contexts made from it: what a restarted worker loads again to make them,
/// and the description it must repeat. Its nodes hold it.
pub(crate) struct Engine {
    pub path: Vec<u8>,
    pub id: Vec<u8>,
    pub description: Vec<u8>,
}

/// A node's pointer as its process lists it (the node is boxed, its address fixed until it is dropped, which disowns it).
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct NodePtr(pub *const Node);
// SAFETY: a node is used across threads as the C++ WorkerHost was, each field under the lock or thread it says.
unsafe impl Send for NodePtr {}
impl NodePtr {
    fn get(&self) -> &Node {
        // SAFETY: listed only while the node lives (adopt in its making, disown in its drop).
        unsafe { &*self.0 }
    }
}

/// What the process's control lock guards (Process::c).
pub(crate) struct Ctl {
    pub socket: Socket,
    pub making: *const Engine,   // the engine an effect context is being made from (reserve)
    pub restarting: bool,        // the nodes' worker indexes are the old worker's
    pub restart_refusal: String, // the last restart failed because a plugin refused the state it was given back
    pub saves: u32,
    pub owed: i64, // ask_briefly's reply not yet come: when the worker is lost for it (sys::steady_ns); 0: none owed
    #[cfg(target_os = "linux")]
    pub cgroup: PathBuf, // with OSCAIRN_CGROUP: this worker's cgroup
}
/// Failure state, the failureMutex's.
#[derive(Default)]
struct Failure {
    blamed: u32,    // the worker's index of the node a crash or hang is put down to (u32::MAX: none), read as it failed
    text: String,   // failureText
    reason: String, // the supervisor's
    count: u64,     // the times it failed
}
/// The supervisor's (superviseMutex).
#[derive(Default)]
struct Supervision {
    stopping: bool,
    restarts: Vec<i64>, // steady ns of the restarts within the last minute
}

/// One worker process and what its nodes share: the control socket, the supervisor, the block budget and the restart
/// policy. Requests and node changes hold `control`.
pub(crate) struct Process {
    pub program: String,
    pub frames: u32,
    pub offline: bool,      // ProcessingMode::Offline: the plugins' clap.render mode, given them again at each restart
    pub policy_limit: u64,  // the placement policy's, in bytes; 0: none
    rate: AtomicU64,        // f64: the rate a (re)started worker loads at; also the pool's choice without control
    pub pooled: AtomicBool, // RFC 0045: one of the pool's plugin hosts (else a worker of one plugin's own)
    pub slot: AtomicI32,    // a `chain` or `pool` process's number (audioThreadMask); -1: none
    pub alone: AtomicBool,  // a pool's host holding a group placed alone; under the pool's mutex
    bell_fd: i64,
    pub bell: *mut Doorbell,    // its doorbell, which its audio thread sleeps on, kept across restarts
    pub bell_event: sys::Event, // Windows: the doorbell's event
    failure: Mutex<Failure>,
    pub broken: AtomicBool, // the connection closed under a request: the worker died serving it
    pub hang_limit_ns: i64,
    // The allowance per block follows the block length the engine runs (block, from follow), not the most a block can be
    // (frames): a device's buffer is not its period.
    budget_ns: AtomicI64,
    pub block: AtomicU32,
    last_block: AtomicU32,
    allowance_override_ns: AtomicI64,
    spin_us: AtomicI64,          // OSCAIRN_WORKER_SPIN_US as read with the rate
    pub spin_ns: AtomicI64,      // the window it gives the engine's wait for a block; real time only
    reply_seconds: i64,          // how long a control request may take (a big preset load)
    timeout_seconds: AtomicI64,  // the socket's receive timeout as last set: the whole reply's deadline too
    pub memory_limit: AtomicU64, // the policy's, or its plugins' declarations plus a margin (RFC 0025, fit_limit)
    pub memory: AtomicU64,       // the supervisor's latest reading of the worker
    start_file: AtomicU64,       // Linux: its file pages before any plugin loaded (usage), read at its start
    pub cpu: AtomicU64,          // f64 seconds, the supervisor's latest reading
    pub cpu_before: AtomicU64,   // f64: the CPU time of the workers it replaced
    pub control: Mutex<()>,
    c: UnsafeCell<Ctl>, // under control
    pub pid: AtomicI32,
    #[cfg(target_os = "linux")]
    first_out: AtomicI32, // the pid whose out-of-memory score is an opportunistic worker's (order_memory); 0: none
    pub reaped: AtomicBool,         // fail() sets it from the supervisor without control, which a hung request may hold
    pub nodes: Mutex<Vec<NodePtr>>, // changed under control and this lock
    pub assets: AtomicPtr<c_void>,  // the face's AssetResolver, answered through Calls::answer
    pub items: Mutex<Items>,        // what answers oscairn.assets draft 5's list (the table's items), the control layer's
    pub failed: AtomicBool,
    pub generation: AtomicU32,
    pub restarted: AtomicU64,
    pub gave_up: AtomicBool,
    log_name: Arc<LogName>,        // its ring's: its first plugin's, once it loads one
    records: PathBuf,              // recovery records of this worker's nodes; on Linux its home
    pub user: u32,                 // the user the worker runs as (os::worker_user); 0: the engine's, with no sandbox
    supervision: Mutex<Supervision>,
    wake_supervisor: Condvar,
    supervisor: Mutex<Option<std::thread::JoinHandle<()>>>, // off the audio path: a ServiceThread's 512 KiB stack
}
// SAFETY: shared between the engine's threads as the C++ Process was: each field atomic, behind its mutex, or under control.
unsafe impl Send for Process {}
// SAFETY: as Send.
unsafe impl Sync for Process {}

pub(crate) static COUNTER: AtomicU32 = AtomicU32::new(0); // Process::counter: names of shared mappings and record folders
/// The slots of the live `chain` and `pool` processes. A worker's audio thread keeps to the core its slot picks among the
/// workers' cores, so the lowest free one is taken: numbers only ever counted up left the processes that outlive a
/// Performance change on whatever cores their old numbers fell on, several on one with another idle.
static SLOTS: Mutex<Vec<bool>> = Mutex::new(Vec::new());
fn take_slot(slots: &mut Vec<bool>) -> i32 {
    let at = slots.iter().position(|used| !used).unwrap_or(slots.len());
    if at == slots.len() {
        slots.push(false);
    }
    slots[at] = true;
    at as i32
}
fn free_slot(slots: &mut [bool], slot: i32) {
    if let Some(used) = usize::try_from(slot).ok().and_then(|at| slots.get_mut(at)) {
        *used = false;
    }
}
/// Every worker with a node, one audio thread each, counts toward whether workers may spin (audioThreads, against the cores).
pub(crate) static AUDIO_THREADS: AtomicU32 = AtomicU32::new(0);
pub(crate) static CORES: LazyLock<u32> = LazyLock::new(os::usable_cores);
/// The rings' folder, when this process's supervisor keeps logs (RFC 0038): then the workers' output is kept here, each in
/// its plugin's ring, and what goes wrong with them is said on stderr with its level.
static LOG: LazyLock<Option<PathBuf>> = LazyLock::new(oscairn_log::folder);
static MISSES: LazyLock<Mutex<oscairn_log::Misses>> = LazyLock::new(Default::default);
/// Never on the audio thread. One line, whatever a plugin's ID holds.
fn say(line: &str) {
    if LOG.is_some() {
        let line: String = line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("{line}\n").as_bytes());
    }
}
/// What goes with a worker's folder: the engine's around it, where it has one (os::worker_user), which the worker reads and never
/// writes.
fn outer(user: u32, records: &std::path::Path) -> &std::path::Path {
    if user != 0 { records.parent().unwrap_or(records) } else { records }
}
/// A worker's folder goes with a start that fails after it was made (Linux makes one): only a Process, which
/// there is none of yet, removes it (issue 876).
fn home_or_none<T, E>(folder: &std::path::Path, made: Result<T, E>) -> Result<T, E> {
    if made.is_err() {
        let _ = std::fs::remove_dir_all(folder);
    }
    made
}
const MAX_RESTARTS: usize = 3;
/// A block's time, and the hang limit, of what renders offline.
const OFFLINE_NS: i64 = 10_000_000_000;
const MIB64: u64 = 64 << 20;

impl Process {
    pub fn new(program: &str, rate: f64, frames: u32, offline: bool, memory_limit: u64) -> R<Arc<Process>> {
        // What the audio thread reads of these is read here first: reading a setting allocates (on Windows also one not set).
        LazyLock::force(&WORKER_REST);
        LazyLock::force(&CORES);
        // Read here, on the creating thread: OSCAIRN_WORKER_REPLY_SECONDS shortens it for tests; a day at most, so the
        // deadlines' nanoseconds cannot overflow.
        let reply_seconds = std::env::var("OSCAIRN_WORKER_REPLY_SECONDS").ok().map_or(30, |s| atol(&s).clamp(1, 86_400));
        // A name no plugin and no other user can guess and take first.
        let unguessed = std::collections::hash_map::RandomState::new().build_hasher().finish();
        let folder = format!("oscairn-worker-{}-{}-{unguessed}", os::pid(), COUNTER.fetch_add(1, SeqCst));
        let (user, records) = os::worker_user(std::env::temp_dir().join(folder))?;
        let (bell_fd, memory, bell_event) = home_or_none(outer(user, &records), os::doorbell(&format!("/osc-{}-bell-{}", os::pid(), COUNTER.fetch_add(1, SeqCst)), size_of::<Doorbell>()))?;
        crate::worker::dirty_pages(memory, size_of::<Doorbell>()); // no first write faults on the audio thread (Worker.h)
        let bell = memory.cast::<Doorbell>();
        // SAFETY: our new mapping, a doorbell's size: zeroed, the three indexes none.
        unsafe {
            bell.write(std::mem::zeroed());
            (*bell).rendering.store(u32::MAX, Relaxed);
            (*bell).serving.store(u32::MAX, Relaxed);
            (*bell).faulted.store(u32::MAX, Relaxed);
        }
        let p = Process {
            program: program.into(),
            frames,
            offline,
            policy_limit: memory_limit,
            rate: AtomicU64::new(0),
            pooled: AtomicBool::new(false),
            slot: AtomicI32::new(-1),
            alone: AtomicBool::new(false),
            bell_fd,
            bell,
            bell_event,
            failure: Mutex::new(Failure { blamed: u32::MAX, ..Default::default() }),
            broken: AtomicBool::new(false),
            hang_limit_ns: if offline { OFFLINE_NS } else { 250_000_000 },
            budget_ns: AtomicI64::new(0),
            block: AtomicU32::new(0),
            last_block: AtomicU32::new(0),
            allowance_override_ns: AtomicI64::new(0),
            spin_us: AtomicI64::new(0),
            spin_ns: AtomicI64::new(0),
            reply_seconds,
            timeout_seconds: AtomicI64::new(reply_seconds),
            memory_limit: AtomicU64::new(memory_limit),
            memory: AtomicU64::new(0),
            start_file: AtomicU64::new(0),
            cpu: AtomicU64::new(0),
            cpu_before: AtomicU64::new(0),
            control: Mutex::new(()),
            c: UnsafeCell::new(Ctl {
                socket: NO_SOCKET,
                making: std::ptr::null(),
                restarting: false,
                restart_refusal: String::new(),
                saves: 0,
                owed: 0,
                #[cfg(target_os = "linux")]
                cgroup: PathBuf::new(),
            }),
            pid: AtomicI32::new(0),
            #[cfg(target_os = "linux")]
            first_out: AtomicI32::new(0),
            reaped: AtomicBool::new(true),
            nodes: Mutex::new(Vec::new()),
            assets: AtomicPtr::new(std::ptr::null_mut()),
            items: Mutex::new(Items(None, std::ptr::null_mut())),
            failed: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            restarted: AtomicU64::new(0),
            gave_up: AtomicBool::new(false),
            log_name: Arc::new(LogName(Mutex::new("worker".into()))),
            records,
            user,
            supervision: Mutex::new(Supervision::default()),
            wake_supervisor: Condvar::new(),
            supervisor: Mutex::new(None),
        };
        p.set_rate(rate);
        Ok(Arc::new(p))
    }
    /// Under control.
    #[allow(clippy::mut_from_ref)]
    pub fn ctl(&self) -> &mut Ctl {
        // SAFETY: under control, which the caller holds (or the process is not yet shared).
        unsafe { &mut *self.c.get() }
    }
    pub fn rate(&self) -> f64 {
        f64_of(&self.rate)
    }
    pub fn socket(&self) -> Socket {
        self.ctl().socket
    }
    pub fn lock_control(&self) -> Held<'_, ()> {
        lock(&self.control)
    }
    /// The running worker's pid, 0 while it is down.
    pub fn live_pid(&self) -> i32 {
        let _control = self.lock_control();
        if self.reaped.load(SeqCst) { 0 } else { self.pid.load(SeqCst) }
    }
    pub fn doorbell(&self) -> &Doorbell {
        // SAFETY: mapped for the process's life.
        unsafe { &*self.bell }
    }

    /// The rate a (re)started worker loads its plugin at, and the block budget it sets. Under control, while nothing plays
    /// (the constructor, or a rate change with the graph paused).
    pub fn set_rate(&self, rate: f64) {
        self.rate.store(rate.to_bits(), SeqCst);
        // Each block may take the worker's allowance (realtime.h) before it is silenced; a worker that finishes none
        // for hang_limit_ns has failed. Offline rendering waits instead.
        let budget = std::env::var("OSCAIRN_WORKER_BUDGET_US").ok();
        self.allowance_override_ns.store(worker_allowance(0, rate, budget.as_deref()), Relaxed); // 0 frames: only a valid override is not 0
        self.spin_us.store(spin_us(std::env::var("OSCAIRN_WORKER_SPIN_US").ok().as_deref()), Relaxed);
        let b = self.block.load(SeqCst);
        self.retime(if b != 0 { b } else { self.frames });
    }
    /// The budget for blocks of n frames.
    pub fn retime(&self, n: u32) {
        self.block.store(n, SeqCst);
        if self.offline {
            self.budget_ns.store(OFFLINE_NS, SeqCst);
            return;
        }
        let o = self.allowance_override_ns.load(Relaxed);
        let budget = if o != 0 { o } else { worker_allowance(n, self.rate(), None) };
        self.budget_ns.store(budget, SeqCst);
        let us = self.spin_us.load(Relaxed);
        self.spin_ns.store(spin_ns(us, budget), SeqCst);
    }
    /// The audio thread, with each block's length: one that comes twice in a row is the running length (the odd tail of a
    /// callback longer than the engine's block does not move it); none longer than `frames` counts.
    pub fn follow(&self, n: u32) {
        let n = n.min(self.frames);
        if n != 0 && self.last_block.swap(n, Relaxed) == n && n != self.block.load(Relaxed) {
            self.retime(n);
        }
    }
    pub fn budget(&self) -> i64 {
        self.budget_ns.load(Relaxed)
    }

    /// Starts a worker process with no plugin in it, its audio thread waiting at the doorbell. Under control.
    pub fn start(&self) -> R<()> {
        self.spawn()?;
        self.started()
    }
    /// start's two halves: the process spawned and told to initialize, then its answer awaited, so several can start at
    /// once (prestartWorkers). Under control.
    pub fn spawn(&self) -> R<()> {
        let (socket, pid, output) = os::spawn(&self.program, &self.policy_limit.to_string(), &self.slot.load(Relaxed).to_string(), self.user, &self.records, LOG.is_some())?;
        if let (Some(folder), Some(output)) = (&*LOG, output) {
            let name = self.log_name.clone();
            oscairn_log::capture_worker(folder, Box::new(move || lock(&name.0).clone()), pid as u32, output, sys::unlock_stack);
        }
        self.ctl().socket = socket;
        self.ctl().owed = 0; // the worker before's
        self.pid.store(pid, SeqCst);
        self.reaped.store(false, SeqCst);
        self.join_cgroup(); // before it loads anything, so the plugin is charged to its own cgroup
        self.receive_timeout(socket, self.reply_seconds);
        self.broken.store(false, SeqCst);
        let bell = self.doorbell();
        bell.sleeping.store(0, SeqCst);
        bell.rendering.store(u32::MAX, SeqCst);
        bell.serving.store(u32::MAX, SeqCst);
        bell.faulted.store(u32::MAX, SeqCst);
        record!(begin(socket, self.rate(), self.frames, u8::from(self.offline)));
        wire::send(socket, &Writer(Vec::new()).u8(wire::INIT).f64(self.rate()).u32(self.frames).u8(u8::from(self.offline)).0)?;
        os::send_mapping(socket, self.bell_fd, self.bell_event)?;
        Ok(())
    }
    pub fn started(&self) -> R<()> {
        match self.receive(self.socket()) {
            Err(e) if e == TIMEOUT => return Err(self.lost(&e)),
            r => {
                expect(r?)?;
            }
        }
        #[cfg(target_os = "linux")]
        self.start_file.store(os::resident_file_bytes(&os::proc_text(self.pid.load(Relaxed), "status")), SeqCst); // initialized, no plugin yet
        Ok(())
    }
    pub(super) fn set_assets(&self, assets: Option<oscairn_clap_host::oscairn_clap_assets>) {
        self.assets.store(assets.map_or(std::ptr::null_mut(), |a| a.context), SeqCst);
        *lock(&self.items) = Items(assets.and_then(|a| a.items), assets.map_or(std::ptr::null_mut(), |a| a.items_context));
    }
    /// Loads a plugin into the worker. The reply is its node's index and description; the caller then attaches it. A load
    /// gets the full 30 s, whatever the requests' timeout. Under control.
    pub fn load(&self, path: &[u8], id: &[u8], memory_room: u64) -> R<Reader> {
        self.name_log(id);
        let socket = self.socket();
        self.receive_timeout(socket, 30i64.max(self.reply_seconds));
        let r = self.exchange(&Writer(Vec::new()).u8(wire::LOAD).str(path).str(id).u64(memory_room).0, false);
        self.receive_timeout(socket, self.reply_seconds);
        r
    }
    /// Its ring named by its first plugin, before the load where the ID is known (an empty one asks for the file's first).
    fn name_log(&self, id: &[u8]) {
        let mut name = lock(&self.log_name.0);
        if *name == "worker" && !id.is_empty() {
            *name = oscairn_log::worker_name(&String::from_utf8_lossy(id));
        }
    }
    /// The socket's receive timeout, which also bounds a whole reply (receive).
    fn receive_timeout(&self, socket: Socket, seconds: i64) {
        os::receive_timeout(socket, seconds);
        self.timeout_seconds.store(seconds, SeqCst);
    }
    /// One reply, whole within the receive timeout however slowly its bytes come.
    pub(super) fn receive(&self, socket: Socket) -> wire::Wire<Vec<u8>> {
        wire::receive_by(socket, sys::steady_ns() + self.timeout_seconds.load(SeqCst) * 1_000_000_000)
    }
    /// Whether a message of the block's hand-over went through; else the connection is out of step with the worker or gone,
    /// and so is the worker: the next request would read the wrong reply. Under control.
    pub(super) fn in_step<T>(&self, went: wire::Wire<T>) -> R<T> {
        went.map_err(|e| if e == TIMEOUT { self.lost(&e) } else { self.broke(e) })
    }
    /// A node the worker just described gets no shared block: the message it waits for says so, and its answer is read.
    /// Under control.
    fn without_block(&self) -> R<()> {
        let socket = self.socket();
        record!(message(socket, &[0u8], true));
        self.in_step(wire::send(socket, &[0]))?;
        expect(self.in_step(self.receive(socket))?).map(|_| ())
    }
    /// A described node the engine does not take (attach): let go in the worker, whose other plugins play on. `described`:
    /// its block is still waited for. Under control.
    pub(super) fn decline(&self, node: u32, described: bool) {
        if described && self.without_block().is_err() || self.failed.load(SeqCst) || self.broken.load(SeqCst) {
            return; // lost, or no node was made there
        }
        let _ = self.exchange(&Writer(Vec::new()).u8(wire::DESTROY_NODE).u32(node).0, true);
    }
    /// The worker's index of the node a failure is put down to (u32::MAX: none known), from its doorbell: the thread that
    /// crashed (faulted), the audio thread that hung (rendering), the request not answered (serving).
    pub fn blame(&self, index: &AtomicU32) {
        lock(&self.failure).blamed = index.load(Relaxed);
    }

    /// A reply that did not come in time: the worker is alive, and its late reply would be read as the next request's, so
    /// it is failed and killed, and the supervisor reaps and restarts it. A closed connection is a worker dying, which the
    /// supervisor sees and names. Under control.
    fn lost(&self, e: &str) -> Error {
        let why = format!("Plugin worker stopped answering: {e}");
        self.blame(&self.doorbell().serving);
        {
            let mut f = lock(&self.failure);
            f.reason = why.clone();
            f.text = why.clone();
            f.count += 1;
        }
        self.say_failed(&why);
        self.failed.store(true, SeqCst);
        FAILURES.fetch_add(1, Relaxed);
        let pid = self.pid.load(SeqCst);
        if pid > 0 {
            os::kill_process(pid, os::SIGKILL);
        }
        Error::Runtime(why)
    }

    /// Under a ReplyBound (an open), until the reply can be read, the worker failed (lost) once it has made no progress for
    /// the bound: no CPU time used and, on Linux, its request thread neither running, runnable nor waiting on a disk; or
    /// once the exchange's `deadline` (sys::steady_ns) passed. Under control.
    fn await_reply(&self, stall_ms: u64, deadline: i64) -> R<()> {
        let pid = self.pid.load(SeqCst);
        let mut still = sys::steady_ns();
        let mut cpu = os::usage(pid, 0).1;
        loop {
            match sys::poll_in(self.socket(), 20) {
                Ok(n) if n > 0 => return Ok(()),
                Err(false) => return Ok(()), // the connection closed or an error: receive says which
                _ => {}
            }
            let now = sys::steady_ns();
            let mut moving = false;
            let c = os::usage(pid, 0).1;
            if c != cpu {
                cpu = c;
                moving = true;
            }
            #[cfg(target_os = "linux")]
            {
                let stat = os::proc_text(pid, "stat"); // "pid (name) S ...": the main thread, which serves requests
                if let Some(at) = stat.rfind(") ") {
                    if let Some(&s) = stat.as_bytes().get(at + 2) {
                        moving = moving || s == b'R' || s == b'D';
                    }
                }
            }
            if moving {
                still = now;
            }
            if (now - still) as u64 >= stall_ms * 1_000_000 || now >= deadline {
                return Err(self.lost(TIMEOUT));
            }
        }
    }

    /// One request and its reply, answering the worker's asset and memory requests in between; bounded: a ReplyBound on this
    /// thread applies (a load is not, which may take its full 30 s). Under control.
    pub fn exchange(&self, message: &[u8], bounded: bool) -> R<Reader> {
        self.settle()?;
        let deadline = self.tell(message)?;
        self.answer(deadline, bounded)
    }
    /// A question the engine can do without (a widget's numbers, RFC 0051): its reply awaited for `wait_ms` alone. None: it
    /// did not come in time, or an earlier one is still owed. It is then read and dropped before the next request, so a
    /// slow answer costs the asker its numbers and not the worker its sound; past the receive timeout the worker is lost
    /// as any silent one. Under control.
    pub fn ask_briefly(&self, message: &[u8], wait_ms: i32) -> R<Option<Reader>> {
        if self.owes()? {
            return Ok(None);
        }
        self.settle()?;
        let deadline = self.tell(message)?;
        if !self.readable(wait_ms) {
            self.ctl().owed = deadline;
            return Ok(None);
        }
        self.answer(deadline, false).map(Some)
    }
    /// Whether ask_briefly's late reply is still to come, so a request now would wait for it. Under control.
    pub fn owes(&self) -> R<bool> {
        let owed = self.ctl().owed;
        if owed == 0 || self.readable(0) {
            return Ok(false);
        }
        if sys::steady_ns() >= owed {
            return Err(self.lost(TIMEOUT));
        }
        Ok(true)
    }
    /// The late reply read and dropped, waiting out what is left of its time. Under control.
    fn settle(&self) -> R<()> {
        let owed = std::mem::take(&mut self.ctl().owed);
        if owed != 0 {
            if let Err(e) = self.answer(owed, false) {
                if self.failed.load(SeqCst) || self.broken.load(SeqCst) {
                    return Err(e);
                } // else the worker's own refusal, dropped as its answer would be
            }
        }
        Ok(())
    }
    /// Something to read within `wait_ms`: a message, or the connection's end, which reading names.
    fn readable(&self, wait_ms: i32) -> bool {
        let until = sys::steady_ns() + i64::from(wait_ms) * 1_000_000;
        loop {
            match sys::poll_in(self.socket(), ((until - sys::steady_ns() + 999_999) / 1_000_000).max(0) as _) {
                Err(true) => continue, // EINTR
                r => return r != Ok(0),
            }
        }
    }
    /// A connection that broke under a request is the worker failing, counted now (workerFailures): an open reads again
    /// only when the count rose during its pass (Session::readTaking).
    fn broke(&self, e: String) -> Error {
        self.broken.store(true, SeqCst);
        FAILURES.fetch_add(1, Relaxed);
        Error::Runtime(e)
    }
    /// The request sent, and the deadline of its whole exchange (sys::steady_ns).
    fn tell(&self, message: &[u8]) -> R<i64> {
        REQUESTS.fetch_add(1, Relaxed);
        let socket = self.socket();
        let deadline = sys::steady_ns() + self.timeout_seconds.load(SeqCst) * 1_000_000_000;
        record!(message(socket, message, false));
        match wire::send_by(socket, message, deadline) {
            Err(e) if e == TIMEOUT => Err(self.lost(&e)),
            r => r.map(|()| deadline).map_err(|e| self.broke(e)),
        }
    }
    /// The reply to the request just sent, by `deadline`, the worker's own requests answered in between (exchange).
    fn answer(&self, deadline: i64, bounded: bool) -> R<Reader> {
        let broke = |e: String| self.broke(e);
        let socket = self.socket();
        // The whole exchange, the worker's requests in between included, gets the receive timeout once, by the clock; and
        // the worker's requests are capped. Past either, or a worker not reading what the engine sends, it is lost as a
        // silent one. The time the engine spends answering asset requests (copying a big file) moves the deadline on, as it
        // is not the worker's, up to the timeout once more: a worker asking again and again still cannot hold the thread.
        let (deadline, mut credit) = (Cell::new(deadline), self.timeout_seconds.load(SeqCst) * 1_000_000_000);
        let send = |m: &[u8]| match wire::send_by(socket, m, deadline.get()) {
            Err(e) if e == TIMEOUT => Err(self.lost(&e)),
            r => r.map_err(broke),
        };
        let mut asked = 0u32;
        loop {
            let stall = REPLY_STALL.with(Cell::get);
            if bounded && stall != 0 {
                self.await_reply(stall, deadline.get())?;
            }
            let reply = match wire::receive_by(socket, deadline.get()) {
                Ok(r) => r,
                Err(e) if e == TIMEOUT => return Err(self.lost(&e)),
                Err(e) => return Err(broke(e)),
            };
            let kind = reply.first().copied();
            if kind != Some(wire::DONE) {
                asked += 1;
                if asked > MAX_ASKED {
                    return Err(self.lost("too many requests of its own during one of the engine's"));
                }
            }
            if kind == Some(wire::RESERVE) {
                let mut r = Reader { data: reply, at: 1 };
                let mut answer = vec![wire::DONE];
                if let Err(e) = self.reserve(&mut r) {
                    answer = [&[wire::FAILED][..], e.text().as_bytes()].concat();
                }
                record!(message(socket, &answer, true));
                send(&answer)?;
                continue;
            }
            if !matches!(kind, Some(wire::RESOLVE_ASSET | wire::CREATE_ASSET | wire::LIBRARY_ROOT | wire::RESOLVE_SAMPLE | wire::ITEMS)) {
                return expect(reply);
            }
            // The store locks itself, so a restart may resolve from the supervisor thread.
            let resolver = self.assets.load(SeqCst);
            let began = sys::steady_ns();
            let answer = match calls().and_then(|c| c.answer) {
                _ if kind == Some(wire::ITEMS) => self.items_answer(&reply),
                Some(answer) if !resolver.is_null() => {
                    let mut out = Vec::new();
                    unsafe extern "C" fn keep(to: *mut c_void, bytes: *const u8, n: usize) {
                        // SAFETY: the face's answer, alive for the call; ours to copy.
                        unsafe { (*to.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(bytes, n)) };
                    }
                    // SAFETY: the face's call, given the request and our vector to fill.
                    unsafe { answer(resolver, self.user, reply.as_ptr(), reply.len(), keep, (&mut out as *mut Vec<u8>).cast()) };
                    out
                }
                _ => [&[wire::FAILED][..], b"No sound asset store"].concat(),
            };
            let spent = (sys::steady_ns() - began).min(credit);
            credit -= spent;
            deadline.set(deadline.get() + spent);
            record!(message(socket, &answer, true));
            send(&answer)?;
        }
    }

    /// oscairn.assets draft 5's item_count from a plugin in the worker (RFC 0052): the type (1 to 128 bytes, no NUL) and the
    /// highest version, answered from the table's items with each item's fields and version, or why not.
    #[allow(clippy::unnecessary_cast)] // c_char is u8 on some targets
    fn items_answer(&self, request: &[u8]) -> Vec<u8> {
        let mut r = Reader { data: request.to_vec(), at: 1 };
        let (Ok(type_id), Ok(max_version)) = (r.raw(), r.u32()) else { return [&[wire::FAILED][..], b"Truncated worker message"].concat() };
        let Some(type_id) = std::ffi::CString::new(type_id).ok().filter(|t| (1..=128).contains(&t.as_bytes().len())) else {
            return [&[wire::FAILED][..], b"invalid item type"].concat();
        };
        let Items(items, context) = *lock(&self.items);
        let mut out = vec![oscairn_clap_sys::oscairn_item_t::default(); oscairn_clap_sys::OSCAIRN_ITEMS_MAX as usize];
        // SAFETY: the control layer's call, any thread, given the buffer of the capacity it is told.
        let n = items.map_or(0, |f| unsafe { f(context, type_id.as_ptr(), max_version, out.as_mut_ptr(), oscairn_clap_sys::OSCAIRN_ITEMS_MAX) });
        let text = |b: &[std::ffi::c_char]| b.iter().map(|&c| c as u8).take_while(|&c| c != 0).collect::<Vec<u8>>();
        let mut w = Writer::default();
        w.u8(wire::DONE).u32(n.min(oscairn_clap_sys::OSCAIRN_ITEMS_MAX));
        for i in out.iter().take(n as usize) {
            w.str(&text(&i.type_)).str(&text(&i.id)).str(&text(&i.name)).str(&text(&i.sha256)).str(&text(&i.library)).str(&text(&i.path)).u32(i.version);
        }
        w.0
    }
    /// A worker whose connection broke under a request has failed, though its supervisor may not have seen it yet: so said
    /// at once, so an open that reads again skips its instances and its notice names their nodes.
    pub fn failure(&self) -> String {
        let f = lock(&self.failure);
        if f.text.is_empty() && self.broken.load(SeqCst) {
            "Plugin worker connection lost".into()
        } else {
            f.text.clone()
        }
    }
    /// The times it failed, and why the last time; kept when it plays again.
    pub fn failures(&self) -> (u64, String) {
        let f = lock(&self.failure);
        (f.count, f.reason.clone())
    }
    pub fn fail(&self, why: &str) {
        {
            let mut f = lock(&self.failure);
            f.reason = why.into();
            f.text = why.into();
            f.count += 1;
        }
        self.say_failed(why);
        self.failed.store(true, SeqCst);
        FAILURES.fetch_add(1, Relaxed);
        if !self.reaped.load(SeqCst) {
            let pid = self.pid.load(SeqCst);
            os::kill_process(pid, os::SIGKILL);
            os::reap(pid, true);
            self.reaped.store(true, SeqCst);
        }
    }
    /// The failure in the log, with the plugin it is put down to; else every one in the worker.
    fn say_failed(&self, why: &str) {
        if LOG.is_none() {
            return;
        }
        let blamed = lock(&self.failure).blamed;
        let nodes = lock(&self.nodes);
        let one = nodes.iter().find(|n| n.get().worker_node() == blamed);
        let mut ids: Vec<_> = one.map_or_else(|| nodes.iter().collect(), |n| vec![n]).iter().map(|n| String::from_utf8_lossy(n.get().id())).collect();
        ids.dedup();
        say(&format!("<3>plugin {} failed: {why}", ids.join(", ")));
    }
    fn kill_unreaped(&self) {
        let pid = self.pid.load(SeqCst);
        if pid > 0 && !self.reaped.load(SeqCst) {
            os::kill_process(pid, os::SIGKILL);
            os::reap(pid, true);
            self.reaped.store(true, SeqCst);
        }
    }

    /// A node joins or leaves this worker; a worker with nodes is an audio thread (AUDIO_THREADS).
    pub fn adopt(&self, n: *const Node) {
        let mut nodes = lock(&self.nodes);
        if nodes.is_empty() {
            AUDIO_THREADS.fetch_add(1, Relaxed);
        }
        nodes.push(NodePtr(n));
    }
    pub fn disown(&self, n: *const Node) {
        let mut nodes = lock(&self.nodes);
        let before = nodes.len();
        nodes.retain(|p| p.0 != n);
        if nodes.len() != before && nodes.is_empty() {
            AUDIO_THREADS.fetch_sub(1, Relaxed);
        }
    }
    fn listed(&self) -> Vec<NodePtr> {
        lock(&self.nodes).clone()
    }

    // ---- Memory (RFC 0025) ----

    /// When every node's plugin declares its memory (oscairn.memory), the worker's limit is what they declare (the engine's
    /// shared bytes once, each context's own) plus half again and 64 MiB for the worker itself, replacing the policy's flat
    /// limit, also as its cgroup's memory.max on Linux. A worker whose plugin declares nothing keeps it. ask: query a node
    /// whose declaration is not known (else none); extra: one more node's. Under control.
    pub fn fitted(&self, ask: bool, extra: Option<&oscairn_memory_t>) -> R<Option<u64>> {
        let list = self.listed(); // nodes change only under control
        if list.is_empty() && extra.is_none() {
            return Ok(None);
        }
        let mut declared = 0u64;
        let mut shared: BTreeMap<*const Engine, u64> = BTreeMap::new();
        let mut add = |m: oscairn_memory_t, engine: *const Engine, grown: u32| -> R<()> {
            // Every node of one engine reports the same shared bytes, so the largest is the engine's: counted once even when
            // its root node is gone. Sounds prepared since its declaration count its context bytes each.
            self.credible(&m)?;
            let mut m = m;
            m.context_bytes = m.context_bytes.wrapping_add(m.context_bytes.wrapping_mul(u64::from(grown)));
            self.credible(&m)?;
            declared = sum(declared, m.context_bytes.wrapping_add(m.asset_bytes))?;
            let e = shared.entry(engine).or_insert(0);
            *e = (*e).max(m.shared_bytes);
            Ok(())
        };
        for n in list.iter().map(NodePtr::get) {
            let m = if ask { Some(n.declared_locked()?) } else { n.known_declaration() };
            let Some(Some(m)) = m else { return Ok(None) };
            add(m, Arc::as_ptr(n.engine()), n.grown())?;
        }
        if let Some(extra) = extra {
            add(*extra, self.ctl().making, 0)?; // a node being made: an effect context of that engine, or a plugin being loaded
        }
        for bytes in shared.values() {
            declared = sum(declared, *bytes)?;
        }
        Ok(Some(sum(sum(declared, declared / 2)?, MIB64)?))
    }
    /// A declaration no worker could hold is refused before the plugin allocates, never taken as its limit: over four times
    /// the policy's limit (the worker's address space on Linux), over 1 TiB without one, or a sum that overflows.
    fn credible(&self, m: &oscairn_memory_t) -> R<()> {
        let cap = if self.policy_limit != 0 { self.policy_limit.min(1 << 40) * 4 } else { 1 << 40 };
        if sum(sum(m.shared_bytes, m.context_bytes)?, m.asset_bytes)? > cap {
            return Err(NOT_CREDIBLE.into());
        }
        Ok(())
    }
    /// After an operation: lowered no further than what the worker holds now plus its 64 MiB margin (a plugin that just
    /// moved to a smaller mode may still hold the pages it let go), never raised by that. A new process (fresh) is held to its
    /// declarations at once. Under control.
    pub fn fit_limit(&self, fresh: bool) -> R<()> {
        let Some(limit) = self.fitted(true, None)? else { return Ok(()) };
        let mut to = limit;
        let now = self.memory_limit.load(SeqCst);
        if !fresh && to < now {
            to = now.min(to.max(os::usage(self.pid.load(SeqCst), self.start_file.load(SeqCst)).0 + MIB64));
        }
        self.memory_limit.store(to, SeqCst);
        self.limit_cgroup();
        Ok(())
    }
    /// A node is about to activate: its limit raised, if its declaration needs it, before the plugin allocates. A node the
    /// engine has (outside a restart) has its declaration replaced; a node being made is counted as one more. Never lowered
    /// here: the fit_limit after the operation does that. The worker waits for the answer. Under control.
    fn reserve(&self, r: &mut Reader) -> R<()> {
        let index = r.u32()?;
        let mut m: Option<oscairn_memory_t> = None;
        if r.u8()? != 0 {
            m = Some(read_pod(r)?);
        }
        if let Some(m) = &m {
            self.credible(m)?; // before it is kept: Failed, and the worker refuses the activation
        }
        let mut known: Option<NodePtr> = None;
        if !self.ctl().restarting {
            for n in lock(&self.nodes).iter() {
                if n.get().worker_node() == index {
                    known = Some(*n);
                }
            }
        }
        if let Some(n) = known {
            n.get().declare(m);
        }
        if known.is_none() && m.is_none() {
            return Ok(());
        }
        let limit = if known.is_some() { self.fitted(false, None)? } else { self.fitted(false, m.as_ref())? };
        if let Some(limit) = limit {
            if limit > self.memory_limit.load(SeqCst) {
                self.memory_limit.store(limit, SeqCst);
                self.limit_cgroup();
            }
        }
        Ok(())
    }
    /// Before sounds are prepared on a running engine: raised for them, if they need it, never lowered. Under control.
    pub fn raise(&self) -> R<()> {
        if let Some(limit) = self.fitted(true, None)? {
            if limit > self.memory_limit.load(SeqCst) {
                self.memory_limit.store(limit, SeqCst);
                self.limit_cgroup();
            }
        }
        Ok(())
    }

    // RFC 0025, Linux: with a delegated cgroup v2 subtree (OSCAIRN_CGROUP, which the session makes, RFC 0028), each worker in
    // a cgroup of its own whose memory.max is its limit, with no swap. On Windows each has a Job Object of its own, which
    // refuses what it commits past four times its limit. Elsewhere, or without a subtree, the supervisor's reading alone
    // limits it.
    fn join_cgroup(&self) {
        #[cfg(target_os = "linux")]
        {
            self.leave_cgroup();
            let Some(workers) = WORKER_CGROUPS.as_ref() else { return };
            let pid = self.pid.load(SeqCst);
            let cgroup = workers.join(pid.to_string());
            if std::fs::create_dir(&cgroup).is_err() && !cgroup.is_dir() || !os::put(&cgroup.join("cgroup.procs"), &pid.to_string()) {
                eprintln!("oscairn: worker {pid} not in its cgroup");
                let _ = std::fs::remove_dir(&cgroup); // made, and its first write refused: not left behind (issue 876)
                return;
            }
            os::put(&cgroup.join("memory.swap.max"), "0"); // absent without swap accounting
            self.ctl().cgroup = cgroup;
            self.limit_cgroup();
        }
        #[cfg(windows)]
        self.limit_cgroup();
    }
    fn limit_cgroup(&self) {
        #[cfg(target_os = "linux")]
        {
            let c = &self.ctl().cgroup;
            if !c.as_os_str().is_empty() {
                let limit = self.memory_limit.load(SeqCst);
                os::put(&c.join("memory.max"), &if limit != 0 { limit.to_string() } else { "max".into() });
            }
        }
        #[cfg(windows)]
        os::limit_memory(self.pid.load(SeqCst), self.memory_limit.load(SeqCst));
    }
    /// Once its process is reaped.
    fn leave_cgroup(&self) {
        #[cfg(target_os = "linux")]
        {
            let c = &mut self.ctl().cgroup;
            if !c.as_os_str().is_empty() {
                if std::fs::remove_dir(&*c).is_err() && os::put(&c.join("cgroup.kill"), "1") {
                    // What its plugins started out of its process group, ended too (Linux 5.14 and later).
                    for _ in 0..50 {
                        std::thread::sleep(Duration::from_millis(2));
                        if std::fs::remove_dir(&*c).is_ok() {
                            break;
                        }
                    }
                }
                c.clear();
            }
        }
    }

    /// RFC 0025's out-of-memory order, at the reliability levels that set one (apply_memory_policy, which starts a worker at
    /// OOM_SCORE): a worker holding only opportunistic plugins is the kernel's first to end. A restarted worker has a new
    /// pid, so it is scored again.
    #[cfg(target_os = "linux")]
    fn score(&self, opportunistic: bool) {
        let pid = self.pid.load(SeqCst);
        if pid <= 0 || self.reaped.load(SeqCst) || self.failed.load(SeqCst) || opportunistic == (self.first_out.load(Relaxed) == pid) {
            return;
        }
        let score = if opportunistic { 1000 } else { crate::worker::OOM_SCORE };
        if os::put(Path::new(&format!("/proc/{pid}/oom_score_adj")), &score.to_string()) {
            self.first_out.store(if opportunistic { pid } else { 0 }, Relaxed);
        }
    }

    // ---- Supervision and restart ----

    /// Watches the worker: a crash, a block left unanswered past the hang limit with no other finished meanwhile, or memory
    /// over its limit stop it and silence its nodes until it is restarted. One that is only slow plays on.
    fn supervise(&self) {
        let mut s = lock(&self.supervision);
        let mut tick = 0u32;
        while !s.stopping {
            s = s.wait_timeout(&self.wake_supervisor, Duration::from_millis(10));
            if s.stopping || self.gave_up.load(SeqCst) {
                continue;
            }
            if self.failed.load(SeqCst) {
                self.restart(&mut s);
                continue;
            }
            let pid = self.pid.load(SeqCst);
            let (seen, status) = os::reap(pid, false);
            if seen == pid {
                self.reaped.store(true, SeqCst);
                self.ended(status);
                continue;
            }
            // Its memory and CPU time every 100 ms, not each 10 ms tick: reading them (/proc on Linux) was most of the
            // supervisor's cost. A crash and a hang are still seen at the tick.
            let (memory, cpu) = if !tick.is_multiple_of(10) { (0, 0.0) } else { os::usage(pid, self.start_file.load(SeqCst)) };
            tick = tick.wrapping_add(1);
            if memory != 0 {
                self.memory.store(memory, SeqCst);
                self.cpu.store(cpu.to_bits(), SeqCst);
                let limit = self.memory_limit.load(SeqCst);
                if limit != 0 && memory > limit {
                    self.fail(&format!("Plugin used too much memory: {} MB, over its limit of {} MB", memory >> 20, limit >> 20));
                    continue;
                }
            }
            if tick.is_multiple_of(100) && LOG.is_some() && !self.offline {
                self.say_missed();
            }
            let now = sys::steady_ns();
            let mut why = String::new();
            let nodes = lock(&self.nodes);
            let progress = nodes.iter().map(|n| n.get().handed_at()).max().unwrap_or(0);
            for n in nodes.iter() {
                why = n.get().trouble(now, progress, self);
                if !why.is_empty() {
                    break;
                }
            }
            drop(nodes);
            if why.starts_with("Plugin worker crashed") {
                self.blame(&self.doorbell().faulted);
            } else if why.starts_with("Plugin hung") {
                self.blame(&self.doorbell().rendering);
            }
            if !why.is_empty() {
                self.fail(&why);
            }
        }
    }
    /// The blocks its plugins missed in the last second, in the log (RFC 0038's deadline-miss history).
    fn say_missed(&self) {
        let mut misses = lock(&MISSES);
        for n in lock(&self.nodes).iter() {
            misses.add(&String::from_utf8_lossy(n.get().id()), n.get().new_misses());
        }
        for line in misses.due(oscairn_log::now()) {
            say(&format!("<4>{line}"));
        }
    }
    /// A worker reaped with this status: failed, a plugin's crash (not a kill from outside) put down to the node it was in.
    fn ended(&self, status: i32) {
        let signal = os::signal_of(status);
        if signal.is_some_and(|s| s != os::SIGKILL) {
            self.blame(&self.doorbell().faulted);
        }
        self.fail(&match signal {
            Some(s) => format!("Plugin worker crashed (signal {s})"),
            None => format!("Plugin worker exited (status {})", os::exit_of(status)),
        });
    }

    /// A worker that exited, seen now rather than at its supervisor's next tick: failed as the tick would fail it, and the
    /// supervisor woken to restart it. So is one whose connection broke under a request: it is dying, so it is killed and
    /// waited for. Never waits on a worker otherwise.
    pub fn exited_now(&self) -> bool {
        let Ok(s) = self.supervision.try_lock() else { return false };
        if s.stopping || self.gave_up.load(SeqCst) || self.failed.load(SeqCst) {
            return false;
        }
        let Ok(_requests) = self.control.try_lock() else { return false };
        let pid = self.pid.load(SeqCst);
        if self.reaped.load(SeqCst) || pid <= 0 {
            return false;
        }
        let (mut seen, mut status) = os::reap(pid, false);
        if seen == 0 && self.broken.load(SeqCst) && os::kill_process(pid, os::SIGKILL) {
            (seen, status) = os::reap(pid, true); // dying: ended now
        }
        if seen != pid {
            return false;
        }
        self.reaped.store(true, SeqCst);
        self.ended(status);
        drop(s);
        self.wake_supervisor.notify_one();
        true
    }

    /// Brings a failed worker back: a new process with the same plugin and its effect contexts, each node restored and faded
    /// in. After MAX_RESTARTS within a minute the nodes stay silent.
    fn restart(&self, s: &mut Supervision) {
        let now = sys::steady_ns();
        s.restarts.retain(|t| now - t <= 60_000_000_000);
        let report = |text: &str| {
            let mut f = lock(&self.failure);
            f.text = format!("{}; {text}", f.reason);
        };
        // A plugin host failing again and again for no plugin known is not given up, which would silence every plugin in it:
        // its plugins each go to a worker of their own, which give up alone, and it restarts with the one left.
        let split = s.restarts.len() >= MAX_RESTARTS && self.pooled.load(SeqCst) && {
            let nodes = lock(&self.nodes);
            nodes.iter().any(|n| !Arc::ptr_eq(n.get().engine(), nodes[0].get().engine()))
        };
        if s.restarts.len() >= MAX_RESTARTS && !split {
            self.gave_up.store(true, SeqCst);
            // A restart that failed because the plugin refused the state it was given back is why it is silent now, not
            // the crash that began it (oscairn#331).
            let refusal = self.ctl().restart_refusal.clone(); // the supervisor's own restarts write it
            report(&if refusal.is_empty() {
                format!("not restarted: {MAX_RESTARTS} restarts within a minute")
            } else {
                format!("{refusal}; not restarted after {MAX_RESTARTS} restarts within a minute")
            });
            self.say_failed(&self.failure());
            return;
        }
        let _control = self.lock_control(); // the nodes stay as they are while restarting
        let mut list = self.listed();
        for n in &list {
            while n.get().busy() {
                // Audio leaves its last block. One it holds on to (the extra block's, while nothing plays) is waited for at the
                // next checks, not here: a node that goes, and the session with it, needs the control lock.
                if sys::steady_ns() - now > 100_000_000 {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        if split {
            s.restarts.clear();
        }
        s.restarts.push(now);
        for n in &list {
            n.get().capture();
        }
        if split {
            lock(&self.failure).blamed = u32::MAX;
            while list.iter().any(|n| !Arc::ptr_eq(n.get().engine(), list[0].get().engine())) {
                let first = list[0].get().engine().clone();
                self.move_out(&mut list, &first);
            }
        } else if self.pooled.load(SeqCst) {
            self.separate(&mut list);
        }
        if let Err(e) = self.restarted_with(&list) {
            self.kill_unreaped();
            report(&format!("restart failed: {}", e.text())); // tried again on the next check
                                                              // A plugin that refused the state it was given back will keep refusing: its give-up says so (oscairn#331).
            if e.text().contains("CLAP state restore failed") {
                self.ctl().restart_refusal = "refused the saved state it was given back on restart".into();
            }
            return;
        }
        for n in &list {
            n.get().recovered();
        }
        lock(&self.failure).text.clear();
        self.ctl().restart_refusal.clear(); // it played again: a later give-up is its own
        self.generation.fetch_add(1, SeqCst);
        self.restarted.fetch_add(1, Relaxed);
        self.failed.store(false, SeqCst);
    }
    /// restart's new process, its plugins loaded again and each node reconnected and restored. Under control.
    fn restarted_with(&self, list: &[NodePtr]) -> R<()> {
        self.kill_unreaped(); // a worker failed by a lost reply was killed but not yet reaped
        let c = self.ctl();
        if c.socket != NO_SOCKET {
            sys::close_socket(c.socket);
            c.socket = NO_SOCKET;
        }
        let cpu = f64::from_bits(self.cpu.swap(0, SeqCst));
        self.cpu_before.store((f64_of(&self.cpu_before) + cpu).to_bits(), SeqCst);
        self.memory.store(0, SeqCst);
        c.restarting = true;
        let r = (|| -> R<()> {
            self.start()?;
            // Each plugin again, in the order its node came, then the effect contexts made from it. One whose own node is
            // gone is loaded only to make its contexts from, then let go.
            let mut engines: Vec<Arc<Engine>> = Vec::new();
            for n in list {
                if !engines.iter().any(|e| Arc::ptr_eq(e, n.get().engine())) {
                    engines.push(n.get().engine().clone());
                }
            }
            for e in &engines {
                let mut r = self.load(&e.path, &e.id, 0)?; // a restart is not refused for memory (RFC 0025)
                let root = list.iter().find(|n| n.get().is_root() && Arc::ptr_eq(n.get().engine(), e));
                let from = if let Some(root) = root {
                    root.get().reconnect(&mut r, self)?;
                    root.get().worker_node()
                } else {
                    let from = r.u32()?;
                    if r.data[r.at..] != e.description[..] {
                        return Err("the plugin changed".into());
                    }
                    self.without_block()?;
                    from
                };
                for n in list {
                    if !n.get().is_root() && Arc::ptr_eq(n.get().engine(), e) {
                        let mut c = self.exchange(&Writer(Vec::new()).u8(wire::CREATE_EFFECT_CONTEXT).u32(from).0, true)?;
                        n.get().reconnect(&mut c, self)?;
                    }
                }
                if root.is_none() {
                    self.exchange(&Writer(Vec::new()).u8(wire::DESTROY_NODE).u32(from).0, true)?;
                }
            }
            self.ctl().restarting = false;
            for n in list {
                n.get().restore()?;
            }
            // What each node declares now, its restored state's (RFC 0025), not the old worker's.
            for n in list {
                n.get().forget();
            }
            self.fit_limit(true)
        })();
        self.ctl().restarting = false;
        r
    }

    /// RFC 0045: when a shared host failed by a crash or a hang put down to one of its plugins, that plugin's nodes go to a
    /// worker of their own, and the plugin gets a worker of its own from then on; the host restarts with the others. Under
    /// control, the nodes idle.
    fn separate(&self, list: &mut Vec<NodePtr>) {
        let index = std::mem::replace(&mut lock(&self.failure).blamed, u32::MAX);
        let Some(culprit) = list.iter().find(|n| n.get().worker_node() == index) else { return };
        if index == u32::MAX {
            return;
        }
        let engine = culprit.get().engine().clone();
        if list.iter().all(|n| Arc::ptr_eq(n.get().engine(), &engine)) {
            return;
        }
        pool::crashed_in(&engine.id);
        self.move_out(list, &engine);
    }
    /// A plugin's nodes, out of the list to a worker of their own, which starts failed and is restarted with them by its own
    /// supervisor.
    fn move_out(&self, list: &mut Vec<NodePtr>, engine: &Arc<Engine>) {
        let Ok(own) = Process::new(&self.program, self.rate(), self.frames, self.offline, self.policy_limit) else { return };
        own.generation.store(self.generation.load(SeqCst) + 1, SeqCst); // its nodes start afresh, faded in
        own.assets.store(self.assets.load(SeqCst), SeqCst); // or a sampler comes back with no samples
        *lock(&own.items) = *lock(&self.items);
        {
            let (reason, count) = {
                let f = lock(&self.failure);
                (f.reason.clone(), f.count)
            };
            let mut f = lock(&own.failure);
            f.reason = reason.clone();
            f.text = reason;
            f.count = count;
        }
        own.failed.store(true, SeqCst);
        {
            let _control = own.lock_control();
            list.retain(|n| {
                if Arc::ptr_eq(n.get().engine(), engine) {
                    n.get().move_to(&own);
                    false
                } else {
                    true
                }
            });
        }
        own.supervise_from_now();
        pool::track(&own);
    }
    /// Its supervisor started.
    pub fn supervise_from_now(self: &Arc<Self>) {
        struct Ptr(*const Process);
        // SAFETY: the process outlives its supervisor, which its drop joins.
        unsafe impl Send for Ptr {}
        let p = Ptr(Arc::as_ptr(self));
        let thread = std::thread::Builder::new().name("oscairn-supervisor".into()).stack_size(crate::worker::THREAD_STACK).spawn(move || {
            let p = p;
            sys::unlock_stack();
            // SAFETY: as Ptr.
            unsafe { &*p.0 }.supervise();
        });
        *lock(&self.supervisor) = thread.ok();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(supervisor) = lock(&self.supervisor).take() {
            lock(&self.supervision).stopping = true;
            self.wake_supervisor.notify_all();
            let _ = supervisor.join();
        }
        let socket = self.socket();
        let asked = socket != NO_SOCKET && !self.failed.load(SeqCst);
        if asked {
            self.receive_timeout(socket, 1);
            let _control = lock(&self.control);
            let _ = self.exchange(&[wire::SHUTDOWN], true);
        }
        if socket != NO_SOCKET {
            sys::close_socket(socket);
            self.ctl().socket = NO_SOCKET;
        }
        let pid = self.pid.load(SeqCst);
        if pid > 0 && !self.reaped.load(SeqCst) {
            let mut i = 0;
            while asked && i < 100 && os::reap(pid, false).0 == 0 {
                std::thread::sleep(Duration::from_millis(10));
                i += 1;
            }
            if os::reap(pid, false).0 == 0 {
                os::kill_process(pid, os::SIGKILL);
                os::reap(pid, true);
            }
            self.reaped.store(true, SeqCst);
        }
        self.leave_cgroup();
        free_slot(&mut lock(&SLOTS), self.slot.load(SeqCst)); // its audio thread is gone with it
        let _ = std::fs::remove_dir_all(outer(self.user, &self.records));
        os::undoorbell(self.bell_fd, self.bell.cast(), size_of::<Doorbell>(), self.bell_event);
    }
}

const NOT_CREDIBLE: &str = "Plugin's memory declaration is not credible";
/// Throws on overflow, as a declaration not credible.
fn sum(a: u64, b: u64) -> R<u64> {
    a.checked_add(b).ok_or_else(|| NOT_CREDIBLE.into())
}
/// std::atol's: leading digits, 0 for none.
fn atol(s: &str) -> i64 {
    let s = s.trim_start();
    let (sign, digits) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    sign * digits.bytes().take_while(u8::is_ascii_digit).fold(0i64, |n, d| n.saturating_mul(10).saturating_add(i64::from(d - b'0')))
}
/// A plain struct read whole from a message, as Reader::bytes(&v, sizeof v).
fn read_pod<T: Copy>(r: &mut Reader) -> R<T> {
    let b = r.bytes(size_of::<T>())?;
    // SAFETY: T is a plain C struct of numbers (any bytes are a value), read unaligned from the message's bytes.
    Ok(unsafe { b.as_ptr().cast::<T>().read_unaligned() })
}
/// A reply's Done, else its failure: Invalid as invalid_argument, the rest as runtime_error.
pub(crate) fn expect(reply: Vec<u8>) -> R<Reader> {
    match reply.first() {
        None => Err("Empty reply from plugin worker".into()),
        Some(&wire::INVALID) => Err(Error::Invalid(String::from_utf8_lossy(&reply[1..]).into_owned())),
        Some(&wire::DONE) => Ok(Reader { data: reply, at: 1 }),
        Some(_) => Err(Error::Runtime(String::from_utf8_lossy(&reply[1..]).into_owned())),
    }
}

#[cfg(target_os = "linux")]
/// The engine moves itself into engine/ first: cgroup v2 keeps processes out of a cgroup whose controllers are enabled for
/// its children. None when there is no subtree.
static WORKER_CGROUPS: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let root = std::env::var("OSCAIRN_CGROUP").ok().filter(|r| !r.is_empty())?;
    let r = PathBuf::from(&root);
    let _ = std::fs::create_dir_all(r.join("engine"));
    let _ = std::fs::create_dir_all(r.join("workers"));
    if !os::put(&r.join("engine").join("cgroup.procs"), &os::pid().to_string())
        || !os::put(&r.join("cgroup.subtree_control"), "+memory")
        || !os::put(&r.join("workers").join("cgroup.subtree_control"), "+memory")
    {
        eprintln!("oscairn: OSCAIRN_CGROUP {root} is not a delegated cgroup v2 subtree; workers have no cgroups");
        return None;
    }
    os::put(&r.join("engine").join("memory.swap.max"), "0"); // absent without swap accounting
    Some(r.join("workers"))
});
/// The engine in its cgroup now, not at its first worker: memory stays charged to the cgroup it was first touched in.
pub(crate) fn join_engine_cgroup() {
    #[cfg(target_os = "linux")]
    LazyLock::force(&WORKER_CGROUPS);
}
/// RFC 0025, Linux: what the kernel is told as what is held changes. Every worker's place in the out-of-memory order
/// (`opportunistic`: the lanes of those that hold only opportunistic plugins), and the engine's cgroup's memory.min at what
/// its process holds (its base and the committed memory in it), so its pages are not reclaimed and the files it read stay so.
pub(crate) fn order_memory(opportunistic: &[*const c_void]) {
    #[cfg(target_os = "linux")]
    {
        static SCORED: LazyLock<bool> = LazyLock::new(|| matches!(std::env::var("OSCAIRN_RELIABILITY").as_deref(), Ok("instrument" | "pass-through")));
        if *SCORED {
            for p in pool::all() {
                p.score(opportunistic.contains(&Arc::as_ptr(&p).cast()));
            }
        }
        static HELD: AtomicU64 = AtomicU64::new(0);
        if let Some(root) = WORKER_CGROUPS.as_ref().and_then(|w| w.parent()) {
            let held = os::own_bytes(&os::proc_text(os::pid(), "statm"), 0, sys::page_size() as u64);
            if held.abs_diff(HELD.load(Relaxed)) >= 1 << 20 && os::put(&root.join("engine").join("memory.min"), &held.to_string()) {
                HELD.store(held, Relaxed);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = opportunistic;
}

/// RFC 0045's plugin hosts and every worker listed (pluginHosts, checkWorkers): the pool.
pub(crate) mod pool {
    use super::*;
    use std::collections::BTreeSet;

    /// The pool's state (Pool::mutex): its plugin hosts, the plugins' measured costs, the spares started ahead and each
    /// placement group's process. Held while a new host's control is taken.
    #[derive(Default)]
    pub struct Hosts {
        pub hosts: Vec<Arc<Process>>,
        pub costs: BTreeMap<Vec<u8>, f64>,
        pub spares: Vec<Arc<Process>>,
        pub groups: BTreeMap<Vec<u8>, (Weak<Process>, Weak<()>)>, // the second: its Member, gone with its last plugin
    }
    /// all, crashed: a restart, under its control, records here, so this lock is taken last and alone.
    #[derive(Default)]
    pub struct Listed {
        pub all: Vec<Weak<Process>>,
        pub crashed: BTreeSet<Vec<u8>>,
    }
    pub static HOSTS: LazyLock<Mutex<Hosts>> = LazyLock::new(|| {
        extern "C" {
            fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
        }
        // SAFETY: a plain function, registered once.
        unsafe { atexit(let_go) };
        Mutex::default()
    });
    /// At the engine's exit the pool's hosts and spares are let go, as WorkerHost.cpp's static pool was destroyed: each one no
    /// node holds any more is asked to shut down and reaped. Skipped if another thread holds the pool then.
    extern "C" fn let_go() {
        let Ok(mut h) = HOSTS.try_lock() else { return };
        let (hosts, spares) = (std::mem::take(&mut h.hosts), std::mem::take(&mut h.spares));
        drop(h);
        drop(spares); // in the C++ pool's order of destruction
        drop(hosts);
    }
    pub static LISTED: LazyLock<Mutex<Listed>> = LazyLock::new(Mutex::default);

    pub fn track(p: &Arc<Process>) {
        let mut l = lock(&LISTED);
        l.all.retain(|w| w.strong_count() > 0);
        l.all.push(Arc::downgrade(p));
    }
    pub fn crashed_in(id: &[u8]) {
        lock(&LISTED).crashed.insert(id.to_vec());
    }
    pub fn crashed(id: &[u8]) -> bool {
        lock(&LISTED).crashed.contains(id)
    }
    pub fn all() -> Vec<Arc<Process>> {
        lock(&LISTED).all.iter().filter_map(Weak::upgrade).collect()
    }
    /// A spare for a new process of this kind (chained: a group's, else a worker of its own), its start finished; None when
    /// there is none, or the one there was did not start. Under HOSTS.
    pub fn spare(h: &mut Hosts, program: &str, rate: f64, frames: u32, limit: u64, offline: bool, chained: bool) -> Option<Arc<Process>> {
        let at = h.spares.iter().position(|p| {
            p.program == program
                && p.frames == frames
                && p.policy_limit == limit
                && p.rate() == rate
                && p.offline == offline
                && p.pooled.load(SeqCst) == chained
        })?;
        let taken = h.spares.remove(at);
        let _control = taken.lock_control();
        match taken.started() {
            Ok(()) => Some(taken.clone()),
            Err(_) => {
                taken.failed.store(true, SeqCst);
                None
            }
        }
    }
    fn usable(p: &Process, program: &str, rate: f64, frames: u32, limit: u64) -> bool {
        p.program == program && p.frames == frames && p.policy_limit == limit && p.rate() == rate
    }
    /// Held by a group's plugins (Node::member) and by a load under way: the pool's hosts outlast their plugins, so the
    /// process alone does not tell when a group is gone. None: no group.
    pub type Member = Option<Arc<()>>;
    type Placed = (Arc<Process>, Member);
    /// `key`'s process from here on, and its first member.
    fn group(h: &mut Hosts, key: &[u8], p: &Arc<Process>) -> Member {
        if key.is_empty() {
            return None;
        }
        let member = Arc::new(());
        h.groups.insert(key.to_vec(), (Arc::downgrade(p), Arc::downgrade(&member)));
        Some(member)
    }
    /// RFC 0045's plugin groups: the group's process, while it holds the group's plugins. Under HOSTS.
    fn grouped(h: &mut Hosts, key: &[u8], program: &str, rate: f64, frames: u32, limit: u64) -> Option<Placed> {
        if key.is_empty() {
            return None;
        }
        h.groups.retain(|_, (p, member)| p.strong_count() > 0 && member.strong_count() > 0);
        let (p, member) = h.groups.get(key)?;
        let (p, member) = (p.upgrade()?, member.upgrade()?);
        (!p.failed.load(SeqCst) && !p.gave_up.load(SeqCst) && usable(&p, program, rate, frames, limit)).then_some((p, Some(member)))
    }
    /// A new pooled process started without the pool's lock (a process start, its first reply): listed first, so a pick
    /// meanwhile may choose it and waits for the start on its control; on a failed start unlisted again.
    fn started(
        p: Arc<Process>,
        mut h: Held<'_, Hosts>,
        list: impl Fn(&mut Hosts, &Arc<Process>),
        unlist: impl Fn(&mut Hosts, &Arc<Process>),
    ) -> R<Arc<Process>> {
        let control = p.lock_control();
        list(&mut h, &p);
        drop(h);
        if let Err(e) = p.start() {
            p.failed.store(true, SeqCst); // a pick holding it gives up on it (load_plugin)
            drop(control);
            unlist(&mut lock(&HOSTS), &p);
            return Err(e);
        }
        drop(control);
        p.supervise_from_now();
        track(&p);
        Ok(p)
    }
    /// `chain`: the group's own process, made for its first plugin and gone with its last.
    pub fn chain(key: &[u8], program: &str, rate: f64, frames: u32, limit: u64) -> R<Placed> {
        let mut h = lock(&HOSTS);
        if let Some(placed) = grouped(&mut h, key, program, rate, frames, limit) {
            return Ok(placed);
        }
        if let Some(p) = spare(&mut h, program, rate, frames, limit, false, true) {
            let member = group(&mut h, key, &p);
            drop(h);
            p.supervise_from_now();
            track(&p);
            return Ok((p, member));
        }
        let p = Process::new(program, rate, frames, false, limit)?;
        p.pooled.store(true, SeqCst);
        p.slot.store(take_slot(&mut lock(&SLOTS)), SeqCst);
        let member = group(&mut h, key, &p);
        Ok((started(p, h, |_, _| (), |h, _| drop(h.groups.remove(key)))?, member))
    }
    /// The host for one more instance: a new one while there are fewer than the policy's `count`, else the one that costs
    /// least (then holds fewest nodes); None when every one is failed. A group placed alone takes a new host while there are
    /// fewer than the policy's; the others pass over such a host while one not alone is there. A group is never split.
    pub fn pick(program: &str, rate: f64, frames: u32, limit: u64, count: u32, key: &[u8], alone: bool) -> R<Option<Placed>> {
        // Hosts made for another sample rate, block size or memory limit, which changed while running, go once nothing
        // holds them (a plugin, a load under way); they stayed for good, idle (issue 876). Let go without the pool's lock,
        // as each is asked to shut down.
        let stale: Vec<Arc<Process>> = {
            let mut h = lock(&HOSTS);
            let (kept, stale) = std::mem::take(&mut h.hosts).into_iter().partition(|p| usable(p, program, rate, frames, limit) || Arc::strong_count(p) > 1);
            h.hosts = kept;
            stale
        };
        drop(stale);
        let mut h = lock(&HOSTS);
        h.hosts.retain(|p| !p.gave_up.load(SeqCst)); // its nodes keep it; a new host takes its place
        if let Some(placed) = grouped(&mut h, key, program, rate, frames, limit) {
            return Ok(Some(placed));
        }
        let size = |p: &Process| lock(&p.nodes).len();
        for p in &h.hosts {
            if size(p) == 0 {
                p.alone.store(false, SeqCst); // hosts stay when their plugins go: an empty one holds no group
            }
        }
        let count = count as usize;
        let mut others = false;
        for p in h.hosts.iter().filter(|p| usable(p, program, rate, frames, limit)).take(count) {
            others = others || (!p.alone.load(SeqCst) && !p.failed.load(SeqCst));
        }
        let (mut best, mut least, mut fewest, mut matching): (Option<Arc<Process>>, f64, usize, usize) = (None, 0.0, 0, 0);
        for p in &h.hosts {
            if !usable(p, program, rate, frames, limit) || matching >= count {
                continue; // past the policy's count (a policy changed while hosts stay): unused
            }
            matching += 1;
            if p.failed.load(SeqCst) || (!alone && others && p.alone.load(SeqCst)) {
                continue;
            }
            let c = cost(&h, p);
            let n = size(p);
            // Alone: an empty host first, then the cheapest; the others: the cheapest.
            let better = best.is_none() || if alone && (n == 0) != (fewest == 0) { n == 0 } else { c < least || (c == least && n < fewest) };
            if better {
                (best, least, fewest) = (Some(p.clone()), c, n);
            }
        }
        if matching >= count {
            if let Some(b) = &best {
                if alone && fewest == 0 && others {
                    b.alone.store(true, SeqCst); // empty and others left for the rest
                }
            }
            return Ok(best.map(|b| {
                let member = group(&mut h, key, &b);
                (b, member)
            }));
        }
        let p = Process::new(program, rate, frames, false, limit)?;
        p.pooled.store(true, SeqCst);
        p.alone.store(alone, SeqCst);
        p.slot.store(take_slot(&mut lock(&SLOTS)), SeqCst);
        let member = group(&mut h, key, &p);
        Ok(Some((started(p, h, |h, p| h.hosts.push(p.clone()), |h, p| h.hosts.retain(|q| !Arc::ptr_eq(q, p)))?, member)))
    }
}

/// The placement the face reads from the policy (placementPolicy, placementGroup) for a load: the pool's hosts (0: none),
/// `chain`, whether the policy gives the plugin a worker of its own (its own-host list), and this thread's group.
pub(crate) struct Placement<'a> {
    pub hosts: u32,
    pub chain: bool,
    pub own: bool,
    pub group: &'a [u8],
    pub alone: bool,
}

/// Loads a plugin and attaches its node (loadPluginInWorker): RFC 0045's plugin hosts, in real time, into the pool's host
/// that costs least; with `chain`, into its placement group's own process; else into a worker of its own (a spare started
/// ahead when there is one).
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_plugin(
    program: &str,
    path: &[u8],
    id: &[u8],
    rate: f64,
    frames: u32,
    offline: bool,
    memory_limit: u64,
    memory_room: u64,
    place: &Placement,
    assets: Option<oscairn_clap_host::oscairn_clap_assets>,
) -> R<Box<Node>> {
    let mut placed = None;
    if !offline && (place.hosts != 0 || place.chain) && !place.own && !pool::crashed(id) {
        placed = if place.hosts != 0 {
            pool::pick(program, rate, frames, memory_limit, place.hosts, place.group, place.alone)?
        } else if place.group.is_empty() {
            None
        } else {
            Some(pool::chain(place.group, program, rate, frames, memory_limit)?)
        };
    }
    let (mut process, member) = placed.map_or((None, None), |(p, member)| (Some(p), member));
    if process.as_ref().is_some_and(|p| {
        let _control = p.lock_control();
        p.failed.load(SeqCst)
    }) {
        process = None; // a host that failed since it was picked: a worker of its own instead
    }
    let mut pooled = process.is_some();
    let mut ahead = false; // a spare, started already
    if !pooled {
        process = pool::spare(&mut lock(&pool::HOSTS), program, rate, frames, memory_limit, offline, false);
        ahead = process.is_some();
    }
    let mut process = match process {
        Some(p) => p,
        None => Process::new(program, rate, frames, offline, memory_limit)?, // a worker of its own
    };
    let attempt = |process: &Arc<Process>, pooled: bool, ahead: bool| -> R<Box<Node>> {
        let control = process.lock_control();
        if process.failed.load(SeqCst) {
            return Err(process.failure().into()); // failed in the moment since
        }
        if !pooled && !ahead {
            process.start()?;
        }
        if assets.is_some() {
            process.set_assets(assets);
        }
        let r = process.load(path, id, memory_room)?;
        let engine = Arc::new(Engine { path: path.to_vec(), id: id.to_vec(), description: r.data.get(r.at + 4..).unwrap_or_default().to_vec() });
        let host = Node::attach(process.clone(), r, engine, true, if pooled { member.clone() } else { None })?;
        process.name_log(host.id());
        say(&format!("oscairn: worker {} runs plugin {}", process.pid.load(Relaxed), String::from_utf8_lossy(host.id())));
        if let Err(e) = process.fit_limit(!pooled) {
            drop(control); // which the node's drop takes
            return Err(e);
        }
        Ok(host)
    };
    let host = match attempt(&process, pooled, ahead) {
        Ok(h) => h,
        Err(e) => {
            // A plugin that took a shared host down as it loaded, or kept it from answering (failed by the lost reply), gets
            // a worker of its own from then on; the host's supervisor restarts it with the others.
            let broken = process.broken.load(SeqCst);
            if pooled && (broken || process.failed.load(SeqCst)) {
                pool::crashed_in(id);
            }
            // A worker already running sees only what was there when it started (its sandbox, #648), so not a plugin in a folder
            // made since; a new one does. A file that is no plugin is tried once more too, to the same answer.
            let unseen = cfg!(target_os = "linux") && (pooled || ahead) && e.text().starts_with(oscairn_clap_host::NOT_LOADED);
            if !unseen && (!pooled || !broken) {
                return Err(e);
            }
            // A host that died under the load: whether the plugin took it down cannot be told from here, so it loads once
            // more in that worker of its own. One that hung the host (no reply) is not loaded again.
            process = Process::new(program, rate, frames, offline, memory_limit)?;
            pooled = false;
            attempt(&process, false, false)?
        }
    };
    if !pooled {
        process.supervise_from_now();
        pool::track(&process);
    }
    Ok(host)
}

/// Starts `count` workers ahead of an open's loads, their answer to Init read as each is taken (prestartWorkers).
pub(crate) fn prestart(program: &str, rate: f64, frames: u32, memory_limit: u64, chain: bool, count: usize) {
    let mut started = Vec::new();
    for _ in 0..count {
        let Ok(p) = Process::new(program, rate, frames, false, memory_limit) else { break };
        if chain {
            p.pooled.store(true, SeqCst);
            p.slot.store(take_slot(&mut lock(&SLOTS)), SeqCst); // as chain makes a group's
        }
        let spawned = {
            let _control = p.lock_control();
            p.spawn()
        };
        if spawned.is_err() {
            break; // the loads start theirs as before
        }
        started.push(p);
    }
    lock(&pool::HOSTS).spares.extend(started);
}
/// The spares let go: killed and reaped, not asked to shut down, as none has a plugin.
pub(crate) fn drop_spares() {
    let spares = std::mem::take(&mut lock(&pool::HOSTS).spares);
    for p in spares {
        p.failed.store(true, SeqCst);
    }
}
pub(crate) fn check_workers() -> usize {
    pool::all().iter().filter(|p| p.exited_now()).count()
}
pub(crate) fn set_plugin_cost(id: &[u8], share: f64) {
    if !share.is_finite() || share < 0.0 {
        return;
    }
    lock(&pool::HOSTS).costs.insert(id.to_vec(), share.min(1.0));
}
/// The pids of the worker processes running a plugin (the benches').
#[cfg(unix)]
pub(crate) fn plugin_processes() -> Vec<i32> {
    pool::all().iter().filter(|p| !lock(&p.nodes).is_empty()).map(|p| p.live_pid()).filter(|&pid| pid > 0).collect()
}
/// The plugin host pool's cost of a process: its plugins' costs, a tenth of the block each one not measured yet. Under HOSTS.
pub(crate) fn cost(h: &pool::Hosts, p: &Process) -> f64 {
    lock(&p.nodes).iter().map(|n| h.costs.get(n.get().id()).copied().unwrap_or(0.1)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_process_takes_the_lowest_free_slot_so_those_that_stay_share_no_core() {
        // Three worker cores. A Performance of six chains, of which those on slots 0 and 3 are kept through the change (both
        // on core 0); the next Performance's two chains must not join them there.
        let mut slots = Vec::new();
        let first: Vec<i32> = (0..6).map(|_| take_slot(&mut slots)).collect();
        assert_eq!(first, [0, 1, 2, 3, 4, 5]);
        for gone in [1, 2, 4, 5] {
            free_slot(&mut slots, gone);
        }
        let next = [take_slot(&mut slots), take_slot(&mut slots)];
        assert_eq!(next, [1, 2], "the freed slots, lowest first");
        let mut cores = [0; 3];
        [0, 3, next[0], next[1]].iter().for_each(|s| cores[*s as usize % 3] += 1);
        assert_eq!(cores, [2, 1, 1], "four processes on three cores: no core idle");
        free_slot(&mut slots, -1); // a process with no slot frees none
        free_slot(&mut slots, 99);
        assert_eq!(take_slot(&mut slots), 4);
    }
    #[test]
    fn allowance_is_half_the_period_or_a_valid_override() {
        assert_eq!(worker_allowance(128, 48000.0, None), 1_333_333, "half the block's period");
        assert_eq!(worker_allowance(256, 48000.0, Some("")), 2_666_666);
        assert_eq!(worker_allowance(64, 44100.0, None), 725_623);
        assert_eq!(worker_allowance(128, 48000.0, Some("2000")), 2_000_000, "an override in microseconds");
        assert_eq!(worker_allowance(128, 48000.0, Some("50000")), 50_000_000);
        for bad in ["0", "-5", "1.5", "abc", "99999999999"] {
            assert_eq!(worker_allowance(128, 48000.0, Some(bad)), 1_333_333, "{bad} leaves the derived allowance");
        }
    }
    /// Another user cannot make a worker's folder first: its name is not told by the process and a count alone.
    #[test]
    fn a_worker_s_folder_has_a_name_no_one_can_guess() {
        let last = || {
            let p = Process::new("none", 48000.0, 64, false, 0).unwrap();
            let path = p.records.to_string_lossy().into_owned(); // as root, a folder in the named one
            let name = path.split(['/', '\\']).find(|n| n.starts_with("oscairn-worker-")).unwrap();
            name.rsplit('-').next().unwrap().parse::<u64>().unwrap()
        };
        let (a, b) = (last(), last());
        assert!(a > 1 << 32 && b > 1 << 32 && a.abs_diff(b) > 1 << 32, "{a} {b}"); // each fails once in 2^32
    }
    #[test]
    fn spin_window_is_held_to_half_the_allowance() {
        let allowed = 1_333_333;
        assert_eq!(spin_ns(spin_us(Some("200")), allowed), 200_000, "a spin window within half the allowance");
        assert_eq!(spin_ns(spin_us(Some("5000")), allowed), allowed / 2, "clamped to half the allowance");
        for none in [None, Some(""), Some("0"), Some("-3"), Some("1.5"), Some("2000000")] {
            assert_eq!(spin_ns(spin_us(none), allowed), 0, "{none:?}: none");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_workers_folder_goes_when_its_start_fails_after_it_was_made() {
        let folder = std::env::temp_dir().join(format!("oscairn-worker-test-{}", os::pid()));
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        assert_eq!(home_or_none(&folder, Ok::<_, String>(1)), Ok(1));
        assert!(folder.is_dir(), "kept by a start that goes on");
        // The doorbell refused, as with no descriptor left: here a name no mapping can have.
        assert_eq!(outer(0, &folder), folder);
        let refused = home_or_none(outer(1, &folder.join("inner")), os::doorbell("/osc\0bell", 64)); // 1: a user of its own
        assert_eq!(refused.err().as_deref(), Some("Cannot create a worker's doorbell"));
        assert!(!folder.exists(), "and gone with one that fails");
    }

    /// OSCAIRN_WORKER_MEMORY_MB is a worker's memory limit in MiB; what is not a whole number leaves the default (4096). One test
    /// for the three values, as the environment is the process's.
    #[test]
    fn the_memory_limit_comes_from_the_environment() {
        let limit = |value: &str| {
            std::env::set_var("OSCAIRN_WORKER_MEMORY_MB", value);
            PlacementPolicy::from_env().memory_limit
        };
        let (a, b, c) = (limit("512"), limit("abc"), limit("-5"));
        std::env::remove_var("OSCAIRN_WORKER_MEMORY_MB");
        assert_eq!(a, 512 << 20, "512 gives 512 MiB");
        assert_eq!(b, 4096 << 20, "abc leaves the default");
        assert_eq!(c, 4096 << 20, "-5 leaves the default");
    }
}

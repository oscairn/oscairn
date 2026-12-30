// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugin worker process (RFC 0010, RFC 0045): hosts the CLAP plugins the engine loads into it and their effect
//! contexts, serving the engine's control requests on its socket, every node's blocks rendered by one audio thread
//! behind the worker's doorbell. The C++ worker (Worker.cpp, worker_main.cpp; deleted)
//! in Rust, on the Rust CLAP host directly (oscairn_clap_host::Instance). bindings.rs is the one definition of what the
//! engine and the worker share.
//!
//! The audio thread allocates nothing, takes no lock, touches no file and logs nothing: it renders into the shared
//! blocks, with each node's buffers made before the node is handed to it.
#![allow(clippy::undocumented_unsafe_blocks)] // a process's boundary with the OS and the engine: each unsafe block says why below
mod hostile;
#[cfg(unix)]
pub(crate) mod sys;
#[cfg(windows)]
#[path = "sys_windows.rs"]
pub(crate) mod sys;
pub mod wire;

use crate::bindings::{oscairn_voice_budget_context_t, oscairn_worker_doorbell as Doorbell, oscairn_worker_fused as Fused, oscairn_worker_shared as Shared};
use oscairn_clap_host::event::{Event, SysexPool, SYSEX_BLOCK};
use oscairn_clap_host::{Editor, Failure, Instance, Parameter, Port};
use std::cell::{Cell, UnsafeCell};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;
use std::time::Duration;
use sys::Socket;
use wire::*;

const MAX_EVENTS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_EVENTS;
const MAX_OUTPUT_EVENTS: u32 = crate::bindings::OSCAIRN_WORKER_MAX_OUTPUT_EVENTS;
const MAX_PARAMETERS: usize = crate::bindings::OSCAIRN_WORKER_MAX_PARAMETERS as usize;
const MAX_VOICE_NOTES: u32 = crate::bindings::OSCAIRN_WORKER_MAX_VOICE_NOTES;
const MAX_FUSED: u32 = crate::bindings::OSCAIRN_WORKER_MAX_FUSED;
const MAX_CONTEXTS: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS;
const MAX_LEAST: u32 = oscairn_clap_sys::OSCAIRN_VOICE_BUDGET_LEAST;
const MAX_NODES: usize = 256;
/// plugin_host.h's threadStack (512 KiB): a thread of the engine's or the worker's off the audio path, as Rust sets its own size.
pub(crate) const THREAD_STACK: usize = 512 << 10;
/// RFC 0025: a worker's oom_score_adj, that of one with a committed plugin (worker_host's order_memory raises the others').
pub(crate) const OOM_SCORE: i32 = 300;
const NONE: u32 = u32::MAX;
const _: () = assert!(size_of::<crate::event::Event>() == size_of::<Event>() && align_of::<crate::event::Event>() == align_of::<Event>());
const _: () = assert!(size_of::<crate::notes::VoiceNote>() == size_of::<oscairn_clap_sys::oscairn_voice_budget_note_t>());
const _: () = assert!(size_of::<oscairn_voice_budget_context_t>() == size_of::<oscairn_clap_sys::oscairn_voice_budget_context_t>());
const _: () = assert!(size_of::<crate::bindings::oscairn_voice_budget_importance_t>() == size_of::<oscairn_clap_sys::oscairn_voice_budget_importance_t>());

// ---- The shared block (bindings.rs's oscairn_worker_shared) ----

/// Where the shared block's audio ends: the header, then each channel's maxFrames floats, inputs then outputs.
pub(crate) fn audio_end(inputs: u32, outputs: u32, frames: u32) -> usize {
    (size_of::<Shared>() + 4 * (inputs + outputs) as usize * frames as usize + 7) & !7
}
fn shared_bytes(inputs: u32, outputs: u32, frames: u32) -> usize {
    audio_end(inputs, outputs, frames)
}
/// # Safety
/// s is a mapped block at least audio_end() long for its own sizes.
unsafe fn plane(s: *mut Shared, channel: u32) -> *mut f32 {
    // SAFETY: the caller's.
    unsafe { s.add(1).cast::<f32>().add(channel as usize * (*s).maxFrames as usize) }
}
/// # Safety
/// As plane; the pool's offset checked at attach.
unsafe fn pool(s: *mut Shared, at: u32) -> *mut SysexPool {
    if at == 0 {
        std::ptr::null_mut()
    } else {
        unsafe { s.cast::<u8>().add(at as usize).cast() }
    }
}
const SYSEX: u16 = clap_sys::events::CLAP_EVENT_MIDI_SYSEX;
fn is_sysex(e: &Event) -> bool {
    let h = e.header();
    h.space_id == clap_sys::events::CLAP_CORE_EVENT_SPACE_ID && h.type_ == SYSEX
}
/// Worker.h's share: a SysEx event's bytes copied into the pool, its buffer then their offset; false: dropped.
pub(crate) fn share(e: &mut Event, pool: *mut SysexPool) -> bool {
    if !is_sysex(e) {
        return true;
    }
    // SAFETY: the block's pool, ours to write in this block.
    let Some(pool) = (unsafe { pool.as_mut() }) else { return false };
    if !pool.hold(e) {
        return false;
    }
    let mut x: clap_sys::events::clap_event_midi_sysex = e.get();
    x.buffer = (x.buffer as usize - pool.bytes.as_ptr() as usize) as *const u8;
    // SAFETY: the event's own bytes, the struct it holds (written in place, its padding as hold left it).
    unsafe { e.bytes.as_mut_ptr().cast::<clap_sys::events::clap_event_midi_sysex>().write_unaligned(x) };
    true
}
/// Worker.h's unshare: the offset back to a pointer into this process's mapping of the pool; false where it does not fit.
pub(crate) fn unshare(e: &mut Event, pool: *const SysexPool) -> bool {
    if !is_sysex(e) {
        return true;
    }
    if pool.is_null() || e.header().size as usize != size_of::<clap_sys::events::clap_event_midi_sysex>() {
        return false;
    }
    let mut x: clap_sys::events::clap_event_midi_sysex = e.get();
    let offset = x.buffer as usize;
    if offset > SYSEX_BLOCK || x.size as usize > SYSEX_BLOCK - offset {
        return false;
    }
    // SAFETY: the pool's bytes, offset within them.
    x.buffer = unsafe { (*pool).bytes.as_ptr().add(offset) };
    // SAFETY: as in share.
    unsafe { e.bytes.as_mut_ptr().cast::<clap_sys::events::clap_event_midi_sysex>().write_unaligned(x) };
    true
}

/// Writes every page of a shared mapping once, keeping what is there, so no first write on an audio thread faults
/// (Worker.h's dirtyPages: ARMv8.0 has no hardware dirty bits). Off the audio path.
pub(crate) fn dirty_pages(memory: *mut u8, bytes: usize) {
    let page = sys::page_size();
    for at in (0..bytes).step_by(page) {
        // SAFETY: a word at the start of each page of the mapping; an atomic add of 0, safe beside the other process.
        unsafe { AtomicU32::from_ptr(memory.add(at).cast()) }.fetch_add(0, Relaxed);
    }
}

// ---- Cores (realtime.h) ----

#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // the audio thread's cores are set on Linux only
/// A CPU list ("2-3", "1,3"): its bitmask, 0 when empty or malformed.
fn cpu_mask(list: Option<&str>) -> u64 {
    let Some(list) = list.filter(|l| !l.is_empty()) else { return 0 };
    let mut mask = 0u64;
    for part in list.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (Ok(first), Ok(last)) = (first.parse::<u32>(), last.parse::<u32>()) else { return 0 };
        if first > 63 || last > 63 || last < first {
            return 0;
        }
        (first..=last).for_each(|c| mask |= 1 << c);
    }
    mask
}
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
/// realtime.h's audioThreadMask: own (a worker's or the engine's list) over the shared list, one core of it by slot.
fn audio_thread_mask(shared: Option<&str>, own: Option<&str>, slot: i32) -> u64 {
    if own.is_none_or(str::is_empty) {
        return cpu_mask(shared);
    }
    let mask = cpu_mask(own);
    if slot < 0 || mask == 0 {
        return mask;
    }
    let mut k = slot as u32 % mask.count_ones();
    for c in 0..64 {
        if mask >> c & 1 == 1 {
            if k == 0 {
                return 1 << c;
            }
            k -= 1;
        }
    }
    mask
}

// ---- The crash handler ----

static MAPPED: [AtomicPtr<Shared>; MAX_NODES] = [const { AtomicPtr::new(std::ptr::null_mut()) }; MAX_NODES];
static FAULT_BELL: AtomicPtr<Doorbell> = AtomicPtr::new(std::ptr::null_mut());
static AUDIO_THREAD: AtomicUsize = AtomicUsize::new(0);
static CONTROL_THREAD: AtomicUsize = AtomicUsize::new(0);
/// A crash's signal: every block marked, the process ended as the signal would end it.
extern "C" fn crashed(signal: c_int) {
    mark(signal);
    sys::die_of(signal);
}
/// Every shared block marked with the signal, and the node the crashing thread was in named: the engine then tells a crash
/// from a hang, and whose it was.
extern "C" fn mark(signal: c_int) {
    // SAFETY: the doorbell stays mapped for the process's life once set.
    if let Some(b) = unsafe { FAULT_BELL.load(SeqCst).as_ref() } {
        let tid = sys::current_thread_id();
        let faulted = if tid != 0 && tid == AUDIO_THREAD.load(Relaxed) {
            b.rendering.load(Relaxed)
        } else if tid != 0 && tid == CONTROL_THREAD.load(Relaxed) {
            b.serving.load(Relaxed)
        } else {
            NONE
        };
        b.faulted.store(faulted, SeqCst);
    }
    for m in &MAPPED {
        // SAFETY: a block stays mapped while it is listed here.
        if let Some(s) = unsafe { m.load(SeqCst).as_ref() } {
            s.crashed.store(signal as u32, SeqCst);
        }
    }
}

// ---- The engine's side, asked while a request is served ----

/// What the control thread's requests to the engine share: the socket, and the node the request being served activates.
struct Engine {
    socket: Socket,
    node: Cell<u32>,
    listening: Cell<bool>, // a request is being served, so the engine answers asks
}
impl Engine {
    /// A request to the engine and its answer, past its Done.
    fn ask(&self, kind: u8, w: &Writer) -> Result<Reader, String> {
        // From a plugin's timer or window between requests: the engine would take it for the next request's answer.
        if !self.listening.get() {
            return Err("The engine answers a plugin only during its own requests".into());
        }
        let mut m = vec![kind];
        m.extend_from_slice(&w.0);
        send(self.socket, &m)?;
        let answer = receive(self.socket)?;
        match answer.first() {
            None => Err("No answer from the engine".into()),
            Some(&DONE) => Ok(Reader { data: answer, at: 1 }),
            Some(_) => Err(String::from_utf8_lossy(&answer[1..]).into_owned()),
        }
    }
}
/// strnlen's string: up to its NUL, at most `most` bytes.
#[allow(clippy::unnecessary_cast)]
fn text_of(p: *const c_char, most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while !p.is_null() && out.len() < most {
        // SAFETY: the host's string, NUL-terminated or at least `most` bytes long.
        let b = unsafe { *p.add(out.len()) } as u8;
        if b == 0 {
            break;
        }
        out.push(b);
    }
    out
}
/// kick_clap.cpp's report: the reason into the host's message buffer; false.
fn report(message: *mut c_char, capacity: u32, text: &str) -> bool {
    if !message.is_null() && capacity > 0 {
        let n = text.len().min(capacity as usize - 1);
        // SAFETY: the host's buffer of capacity bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), message.cast::<u8>(), n);
            *message.add(n) = 0;
        }
    }
    false
}
fn put(to: *mut c_char, capacity: usize, text: &[u8]) {
    // SAFETY: the host's buffer, which the caller checked holds text and its NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), to.cast::<u8>(), text.len());
        *to.add(text.len()) = 0;
    }
    let _ = capacity;
}
fn engine<'a>(c: *mut c_void) -> &'a Engine {
    // SAFETY: the table's context, run()'s Engine, alive while the plugins are.
    unsafe { &*c.cast::<Engine>() }
}
type AssetRef = oscairn_clap_sys::oscairn_asset_ref_t;
extern "C" fn resolve(c: *mut c_void, r: *mut AssetRef, path: *mut c_char, capacity: u32, message: *mut c_char, size: u32) -> bool {
    // SAFETY: the host's reference.
    let r = unsafe { &mut *r };
    let (library, relative, hash) =
        (text_of(r.library.as_ptr(), r.library.len()), text_of(r.path.as_ptr(), r.path.len()), text_of(r.sha256.as_ptr(), r.sha256.len()));
    let answer = engine(c).ask(RESOLVE_ASSET, Writer::default().str(&library).str(&relative).str(&hash)).and_then(|mut a| Ok((a.raw()?, a.raw()?)));
    match answer {
        Err(e) => report(message, size, &e),
        Ok((file, hash)) => {
            if file.len() + 1 > capacity as usize || hash.len() >= r.sha256.len() {
                return report(message, size, "asset path too long");
            }
            put(path, capacity as usize, &file);
            put(r.sha256.as_mut_ptr(), r.sha256.len(), &hash);
            true
        }
    }
}
extern "C" fn library_root(c: *mut c_void, library: *const c_char, min_version: *const c_char, path: *mut c_char, capacity: u32) -> bool {
    let Ok(mut answer) = engine(c).ask(LIBRARY_ROOT, Writer::default().str(&text_of(library, 256)).str(&text_of(min_version, 128))) else { return false };
    match answer.raw() {
        Ok(root) if !root.is_empty() && root.len() < capacity as usize => {
            put(path, capacity as usize, &root);
            true
        }
        _ => false,
    }
}
/// oscairn.assets draft 5's item_count (RFC 0052): one exchange with the engine, whose answer the worker's host keeps as the
/// instance's snapshot. An item whose fields the engine sent too long for oscairn_item_t is left out, never cut short.
extern "C" fn items(c: *mut c_void, type_: *const c_char, max_version: u32, out: *mut oscairn_clap_sys::oscairn_item_t, capacity: u32) -> u32 {
    let Ok(mut answer) = engine(c).ask(ITEMS, Writer::default().str(&text_of(type_, 128)).u32(max_version)) else { return 0 };
    let Ok(n) = answer.count(28) else { return 0 }; // seven fields of at least four bytes
    let mut written = 0;
    for _ in 0..n {
        let Ok(fields) = (0..6).map(|_| answer.raw()).collect::<Result<Vec<_>, _>>() else { break };
        let Ok(version) = answer.u32() else { break };
        if written == capacity {
            continue;
        }
        // SAFETY: the host's buffer of `capacity` items; plain old data, all zeros valid.
        let item = unsafe { &mut *out.add(written as usize) };
        *item = oscairn_clap_sys::oscairn_item_t::default();
        let slots: [&mut [c_char]; 6] = [&mut item.type_, &mut item.id, &mut item.name, &mut item.sha256, &mut item.library, &mut item.path];
        if fields.iter().zip(&slots).any(|(f, slot)| f.len() >= slot.len() || f.contains(&0)) {
            continue;
        }
        for (f, slot) in fields.iter().zip(slots) {
            put(slot.as_mut_ptr(), slot.len(), f);
        }
        item.version = version;
        written += 1;
    }
    written
}
extern "C" fn create(c: *mut c_void, file: *const c_char, r: *mut AssetRef, message: *mut c_char, size: u32) -> bool {
    let answer = engine(c).ask(CREATE_ASSET, Writer::default().str(&text_of(file, 4096))).and_then(|mut a| Ok((a.raw()?, a.raw()?, a.raw()?)));
    match answer {
        Err(e) => report(message, size, &e),
        Ok((library, path, hash)) => {
            // SAFETY: the host's reference.
            let r = unsafe { &mut *r };
            if library.len() >= r.library.len() || path.len() >= r.path.len() || hash.len() >= r.sha256.len() {
                return report(message, size, "asset reference too long");
            }
            // SAFETY: plain old data, all zeros valid.
            *r = unsafe { std::mem::zeroed() };
            put(r.library.as_mut_ptr(), r.library.len(), &library);
            put(r.path.as_mut_ptr(), r.path.len(), &path);
            put(r.sha256.as_mut_ptr(), r.sha256.len(), &hash);
            true
        }
    }
}
extern "C" fn resolve_sample(
    c: *mut c_void,
    r: *const AssetRef,
    path: *mut c_char,
    capacity: u32,
    at: *mut oscairn_clap_sys::oscairn_sample_location_t,
    message: *mut c_char,
    size: u32,
) -> bool {
    // SAFETY: the host's reference.
    let r = unsafe { &*r };
    let (name, digest) = (text_of(r.path.as_ptr(), r.path.len()), text_of(r.sha256.as_ptr(), r.sha256.len()));
    if !name.starts_with(b"sample:") || (!digest.is_empty() && digest != name[7..]) {
        return report(message, size, &format!("not a sample reference: {}", String::from_utf8_lossy(&name)));
    }
    let answer = engine(c).ask(RESOLVE_SAMPLE, Writer::default().str(&name[7..])).and_then(|mut a| Ok((a.raw()?, a.u64()?, a.u64()?, a.u64()?)));
    match answer {
        Err(e) => report(message, size, &e),
        Ok((pack, offset, length, preload)) => {
            if pack.len() + 1 > capacity as usize {
                return report(message, size, "sample path too long");
            }
            put(path, capacity as usize, &pack);
            // SAFETY: the host's location.
            unsafe { *at = oscairn_clap_sys::oscairn_sample_location_t { offset, length, preload } };
            true
        }
    }
}
/// Before a node activates (RFC 0025), what it declares goes to the engine, which refits the worker's memory limit and
/// answers before the plugin allocates; refused: why (kept until this thread's next refusal).
unsafe extern "C" fn activating(c: *mut c_void, declared: *const oscairn_clap_sys::oscairn_memory_t) -> *const c_char {
    thread_local!(static REFUSED: std::cell::RefCell<CString> = std::cell::RefCell::new(CString::default()));
    let e = engine(c);
    if e.node.get() == NONE {
        return std::ptr::null();
    }
    let mut w = Writer::default();
    w.u32(e.node.get()).u8(u8::from(!declared.is_null()));
    if !declared.is_null() {
        // SAFETY: the host's declaration, plain old data.
        w.bytes(unsafe { std::slice::from_raw_parts(declared.cast::<u8>(), size_of::<oscairn_clap_sys::oscairn_memory_t>()) });
    }
    match e.ask(RESERVE, &w) {
        Ok(_) => std::ptr::null(),
        Err(why) => REFUSED.with(|r| {
            *r.borrow_mut() = CString::new(why.replace('\0', " ")).unwrap_or_default();
            r.borrow().as_ptr() // alive in this thread's slot until its next refusal
        }),
    }
}

// ---- Nodes and the audio thread ----

/// What the audio thread keeps of a node, its alone from the node's publishing until it is taken back.
struct AudioState {
    inputs: Vec<*const f32>,
    outputs: Vec<*mut f32>,
    outputs_no_ctx: Vec<*mut f32>, // same as outputs, with context-bus slots nulled (non-shared ring-out)
    ids: Vec<u32>,
    reported: u64,
    seen: u32,
    // RFC 0045's plugin groups: the engine's output guard mirrored (each channel's last good sample, frames faded since), its
    // output as the guard leaves it when that differs (guarded), the engine's last write seen, and whether a block it
    // rendered has not been guarded yet.
    last_out: Vec<f32>,
    guarded_out: Vec<f32>,
    faded_for: u32,
    published: u32,
    guarded: bool,
    unguarded: bool,
    sizes: [u32; 3], // the block's maxFrames, inputChannels and outputChannels as the engine wrote them (the size-hostile worker's)
}
/// A plugin node of the worker: its plugin, and its shared block (none for a node kept only to make contexts from).
struct Node {
    host: Instance,
    shared: *mut Shared,
    bytes: usize,
    done: sys::Event,    // the event the engine waits on for its block (Windows)
    revision: Cell<u64>, // the parameter info the engine has
    reread: Cell<u64>,   // the value rescans the engine was told of (Service)
    audio: UnsafeCell<AudioState>,
}
impl Drop for Node {
    fn drop(&mut self) {
        sys::close_event(self.done);
    }
}
impl Node {
    /// The plugin's values into the shared block, for the engine to read.
    fn publish(&self) {
        // SAFETY: the node's mapped block.
        let Some(s) = (unsafe { self.shared.as_ref() }) else { return };
        let count = s.parameterCount as usize;
        self.host.parameters(|p| {
            for (i, q) in p.iter().take(count.min(MAX_PARAMETERS)).enumerate() {
                s.parameterValues[i].store(self.host.parameter_value(q.id).to_bits(), Relaxed);
            }
        });
    }
}

/// The worker's one audio thread and what the control thread shares with it: the nodes with a shared block by index, and
/// a count of its passes over them, odd while it is in one, so a node taken out is let go only once no pass can still be
/// using it.
struct Audio {
    bell: AtomicPtr<Doorbell>,
    ring: AtomicUsize, // the doorbell's event (Windows)
    live: [AtomicPtr<Node>; MAX_NODES],
    count: AtomicU32,
    passes: AtomicU32,
    rendered: AtomicU32, // passes that rendered a block: whether the control thread has values to refresh
    stop: AtomicBool,
    rate: AtomicU64,
    frames: AtomicU32,
    slot: i32,
}
// SAFETY: the nodes' audio parts are the audio thread's alone (above); the rest atomics.
unsafe impl Sync for Audio {}
// SAFETY: as above.
unsafe impl Send for Audio {}

const OUTPUT_BOUND: f32 = 1e6;
/// The largest magnitude in the channels, as bits: past OUTPUT_BOUND's for a sample past it, infinite or NaN.
fn magnitude(outputs: &[*mut f32], channels: u32, frames: u32) -> u32 {
    let mut most = 0u32;
    for &o in outputs.iter().take(channels as usize) {
        // SAFETY: an output plane of the block, maxFrames long, frames within it.
        let x = unsafe { std::slice::from_raw_parts(o, frames as usize) };
        let mut lanes = [0u32; 8];
        let mut chunks = x.chunks_exact(8);
        for c in &mut chunks {
            for l in 0..8 {
                lanes[l] = lanes[l].max(c[l].to_bits() & 0x7fff_ffff);
            }
        }
        most = chunks.remainder().iter().fold(lanes.into_iter().fold(most, u32::max), |m, v| m.max(v.to_bits() & 0x7fff_ffff));
    }
    most
}
/// The engine's output guard (audio_cpp.cpp's audio_finish) on a node's last block, for a node another of the worker mixes from.
///
/// # Safety
/// The audio thread's; n's block mapped.
unsafe fn guard(n: *mut AudioState, s: &Shared) {
    // SAFETY: the caller's; no other borrow of n is held across this call.
    let n = unsafe { &mut *n };
    let ring_drop = if s.ringOut != 0 { 0 } else { s.ringOutChannels };
    let ctx_drop = if s.ringOut != 0 || s.contextOutputs != 0 { 0 } else { s.contextBusChannels };
    let channels = s.outputChannels.wrapping_sub(ring_drop.wrapping_add(ctx_drop)).min(n.last_out.len() as u32);
    let frames = s.frames.min(s.maxFrames);
    let fade = ((s.sampleRate * 0.001) as u32).max(1);
    let bad = magnitude(&n.outputs, channels, frames) > OUTPUT_BOUND.to_bits();
    n.guarded = bad;
    if !bad {
        for c in 0..channels as usize {
            if frames > 0 {
                // SAFETY: as in magnitude.
                n.last_out[c] = unsafe { *n.outputs[c].add(frames as usize - 1) };
            }
        }
        n.faded_for = 0;
        return;
    }
    for c in 0..channels as usize {
        for f in 0..frames {
            n.guarded_out[c * s.maxFrames as usize + f as usize] =
                if n.faded_for + f < fade { n.last_out[c] * (fade - 1 - n.faded_for - f) as f32 / fade as f32 } else { 0.0 };
        }
    }
    n.faded_for = fade.min(n.faded_for + frames);
}
/// A node's input mixed from the other nodes of its group as the engine's audio core mixes a step's (audio_mix): in route
/// order, the first route into a channel writing it, a channel without one silent; the same arithmetic, no fused multiply-add.
///
/// # Safety
/// The audio thread's; the nodes listed live, their blocks mapped.
unsafe fn mix(node: &Node, live: &[AtomicPtr<Node>], count: u32) {
    // SAFETY: the caller's.
    unsafe {
        let s = node.shared;
        let frames = (*s).frames.min((*s).maxFrames) as usize;
        let routes = (*s).fusedCount.min(MAX_FUSED) as usize;
        let inputs = (*s).inputChannels;
        let mut written = [false; 64];
        for r in &(&(*s).fused)[..routes] {
            if r.to < inputs.min(64) {
                written[r.to as usize] = true;
            }
        }
        for c in 0..inputs {
            if c >= 64 || !written[c as usize] {
                std::ptr::write_bytes(plane(s, c), 0, frames);
            }
        }
        for k in 0..routes {
            let r: Fused = (*s).fused[k];
            let source = if r.node < count { live[r.node as usize].load(Acquire) } else { std::ptr::null_mut() };
            if !source.is_null() {
                tsan::acquire(&live[r.node as usize]);
            }
            if r.to >= inputs || source.is_null() || (*source).shared.is_null() || r.from as usize >= (*(*source).audio.get()).last_out.len() {
                continue;
            }
            let (src, sa) = (&*source, (*source).audio.get());
            let ss = src.shared;
            // Guarded once a block, at the first route from it: a block the engine wrote (published), or one it rendered.
            if if r.published != 0 { (*sa).published != (*ss).published } else { (*sa).unguarded } {
                (*sa).published = (*ss).published;
                (*sa).unguarded = false;
                guard(sa, &*ss);
            }
            let from: *const f32 =
                if (*sa).guarded { (*sa).guarded_out.as_ptr().add(r.from as usize * (*ss).maxFrames as usize) } else { (&(*sa).outputs)[r.from as usize] };
            let dest = plane(s, r.to);
            let first = r.first != 0;
            if r.live != 0 {
                let (start, end) = (r.start, r.end);
                if start != end {
                    let step = (end - start) / frames as f32;
                    for i in 0..frames {
                        let g = r.gain * (start + step * (i + 1) as f32);
                        *dest.add(i) = if first { *from.add(i) * g } else { *dest.add(i) + *from.add(i) * g };
                    }
                    continue;
                }
                let g = r.gain * end;
                for i in 0..frames {
                    *dest.add(i) = if first { *from.add(i) * g } else { *dest.add(i) + *from.add(i) * g };
                }
                continue;
            }
            if first {
                if r.gain == 1.0 {
                    std::ptr::copy(from, dest, frames);
                } else {
                    (0..frames).for_each(|i| *dest.add(i) = *from.add(i) * r.gain);
                }
            } else if r.gain == 1.0 {
                (0..frames).for_each(|i| *dest.add(i) += *from.add(i));
            } else {
                (0..frames).for_each(|i| *dest.add(i) += *from.add(i) * r.gain);
            }
        }
    }
}

/// One node's block, as the engine handed it.
///
/// # Safety
/// The audio thread's; node live and its block mapped.
unsafe fn render<const H: u8>(node: &Node, index: u32, bell: &Doorbell, live: &[AtomicPtr<Node>], nodes: u32) {
    let _flush = crate::flush::Flush::new(); // each block: a plugin may leave its own setting behind
    let s = node.shared;
    let host = &node.host;
    // SAFETY: the caller's; the block's fields are the worker's to write after the request, the engine's before.
    unsafe {
        let n = node.audio.get();
        let woke = sys::steady_ns();
        let cpu_at_wake = sys::thread_cpu_ns();
        hostile::before_process::<H>(s, (*n).sizes); // first: what a hostile worker wrote over put back
        if (*s).fusedCount != 0 {
            mix(node, live, nodes);
        }
        if (*s).panic.swap(0, AcqRel) != 0 {
            host.panic();
        }
        if (*s).restedBlocks != 0 {
            // Its steady time and idle blocks go on by them; the guard saw silence.
            host.rested((*s).restedFrames, (*s).restedBlocks);
            (*n).last_out.fill(0.0);
            (*n).faded_for = 0;
        }
        // oscairn.voice-budget: the engine's new limits, before the block.
        if (*s).setLimits != 0 {
            let count = (*s).voiceContextCount.min(MAX_CONTEXTS) as usize;
            host.set_voice_limits((*s).voiceLimit, std::slice::from_raw_parts((*s).voiceContexts.as_ptr().cast(), count));
        }
        // SysEx pointed at this process's mapping of the pool.
        let events = (*s).events.as_mut_ptr().cast::<Event>();
        let input_pool = pool(s, (*s).inputPool);
        let mut kept = 0usize;
        for i in 0..(*s).eventCount.min(MAX_EVENTS) as usize {
            let e = &mut *events.add(i);
            if unshare(e, input_pool) {
                *events.add(kept) = *events.add(i);
                kept += 1;
            }
        }
        bell.rendering.store(index, Relaxed);
        let (out_ptrs, outputs) = if (*s).ringOut != 0 {
            if (*s).contextOutputs == 0 && (*s).contextBusChannels != 0 {
                ((*n).outputs_no_ctx.as_ptr(), (*s).outputChannels)
            } else {
                ((*n).outputs.as_ptr(), (*s).outputChannels)
            }
        } else {
            let ctx_drop = if (*s).contextOutputs != 0 { 0 } else { (*s).contextBusChannels };
            ((*n).outputs.as_ptr(), (*s).outputChannels.wrapping_sub((*s).ringOutChannels.wrapping_add(ctx_drop)))
        };
        let transport = if (*s).hasTransport != 0 { &raw const (*s).transport } else { std::ptr::null() };
        let ok = host.process(
            (*n).inputs.as_ptr(),
            (*s).inputChannels,
            out_ptrs,
            outputs,
            (*s).frames,
            if kept > 0 { events } else { std::ptr::null() },
            kept as u32,
            transport.cast(),
        );
        bell.rendering.store(NONE, Relaxed);
        // Values the plugin reported while processing are published with the block.
        let reports = host.parameter_reports();
        if reports != (*n).reported {
            (*n).reported = reports;
            let ids: &[u32] = &(*n).ids;
            for (i, id) in ids.iter().enumerate().take((*s).parameterCount as usize) {
                (*s).parameterValues[i].store(host.parameter_value(*id).to_bits(), Relaxed);
            }
        }
        let emitted = host.output_events();
        let output_pool = pool(s, (*s).outputPool);
        if let Some(p) = output_pool.as_mut() {
            p.used = 0;
        }
        let outs = (*s).outputs.as_mut_ptr().cast::<Event>();
        let mut kept = 0u32;
        for e in emitted {
            if kept >= MAX_OUTPUT_EVENTS {
                break;
            }
            *outs.add(kept as usize) = *e;
            if share(&mut *outs.add(kept as usize), output_pool) {
                kept += 1;
            }
        }
        (*s).outputCount = kept;
        (*s).ok = u32::from(ok);
        (*s).outputDrops.store(host.output_event_drops() + (emitted.len() as u64 - u64::from(kept)), Relaxed);
        let st = host.statistics();
        (*s).blocks.store(st.blocks, SeqCst);
        (*s).droppedEvents.store(st.dropped_events, SeqCst);
        (*s).processErrors.store(st.process_errors, SeqCst);
        (*s).deadlineMisses.store(st.deadline_misses, SeqCst);
        (*s).controlSilences.store(st.control_silences, SeqCst);
        (*s).idleBlocks.store(st.idle_blocks, SeqCst);
        (*s).lastMicroseconds.store(st.last_microseconds.to_bits(), SeqCst);
        (*s).maximumMicroseconds.store(st.maximum_microseconds.to_bits(), SeqCst);
        (*s).asleep.store(u32::from(host.asleep()), Relaxed);
        (*s).restful.store(u32::from(host.restful()), Relaxed);
        (*s).reset = u32::from(host.was_reset());
        (*n).unguarded = true; // guarded when a node of this worker first mixes from this block, not before
        let (voices, cost, notes, count) = host.voice_report();
        (*s).activeVoices = voices;
        (*s).voiceCost = cost;
        (*s).voiceNoteCount = if notes.is_null() { 0 } else { count.min(MAX_VOICE_NOTES) };
        if (*s).voiceNoteCount > 0 {
            std::ptr::copy_nonoverlapping(notes, (*s).voiceNotes.as_mut_ptr().cast(), (*s).voiceNoteCount as usize);
        }
        let (lists, contexts) = host.importance_report();
        (*s).importanceCount = if lists.is_null() { 0 } else { contexts.min(MAX_CONTEXTS) };
        for i in 0..(*s).importanceCount as usize {
            // Each list and the entries it counts: the engine reads no further.
            let from = &*lists.add(i);
            let to = &mut (*s).importance[i];
            to.context = from.context;
            to.voices = from.voices;
            to.count = from.count;
            to.weight = from.weight;
            let n = u32::from(from.count).min(MAX_LEAST) as usize;
            std::ptr::copy_nonoverlapping(from.least.as_ptr().cast::<u8>(), to.least.as_mut_ptr().cast::<u8>(), n * size_of_val(&from.least[0]));
        }
        hostile::after_block::<H>(s);
        (*s).wokeAt = woke;
        (*s).doneAt = sys::steady_ns();
        (*s).cpuNs = sys::thread_cpu_ns() - cpu_at_wake;
        let cpu = f64::from_bits((*s).cpuMicroseconds.load(Relaxed)) + (*s).cpuNs as f64 / 1e3;
        (*s).cpuMicroseconds.store(cpu.to_bits(), Relaxed);
        (*s).done.store((*n).seen, Release);
        // The engine's thread is woken only when it said it sleeps on done: the fence orders the store above before that
        // read, as the engine's orders its flag before its read of done.
        fence(SeqCst);
        if (*s).waiting.load(Relaxed) != 0 {
            sys::wake(&(*s).done, node.done);
        }
    }
}

/// The worker's audio thread: every node with a block pending, in node order, behind the one doorbell. RFC 0045's spin:
/// asleep until shortly before the next period's first block is due, then polling until one comes or as long again after;
/// only while blocks keep coming.
fn audio<const H: u8>(a: Arc<Audio>) {
    AUDIO_THREAD.store(sys::current_thread_id(), SeqCst);
    // SAFETY: mapped at Init, before this thread started, for the process's life.
    let bell = unsafe { &*a.bell.load(Acquire) };
    let ring = a.ring.load(Acquire);
    let (rate, frames) = (f64::from_bits(a.rate.load(Relaxed)), a.frames.load(Relaxed));
    sys::make_realtime(1e6 * f64::from(frames) / rate, a.slot); // the block period, not the larger shared buffer
    let started = sys::thread_usage(); // faults counted from here, rendering
    let mut period_start = 0i64;
    let mut period = 0i64;
    let mut spin = 0u32;
    let mut rendered: [*const Node; MAX_NODES] = [std::ptr::null(); MAX_NODES];
    let sleep = |rung: u32, timeout: i64, realtime: bool| {
        bell.sleeping.store(1, SeqCst);
        if bell.ring.load(SeqCst) == rung {
            let timeout = Duration::from_nanos(timeout.max(0) as u64);
            if realtime {
                sys::wait_shared_realtime(&bell.ring, rung, timeout, ring);
            } else {
                sys::wait_shared(&bell.ring, rung, timeout, ring);
            }
        }
        bell.sleeping.store(0, Relaxed);
    };
    loop {
        // Read before the pass: a block handed after it moves the ring, so it is never slept through.
        let rung = bell.ring.load(SeqCst);
        let mut n = 0usize;
        a.passes.fetch_add(1, SeqCst); // seq_cst with the live loads: detach's wait relies on it
        let count = a.count.load(Acquire).min(MAX_NODES as u32);
        for i in 0..count {
            let node = a.live[i as usize].load(SeqCst);
            if node.is_null() {
                continue;
            }
            tsan::acquire(&a.live[i as usize]);
            // SAFETY: a live node stays alive while a pass may use it (detach waits the pass out); its audio part ours.
            unsafe {
                let s = &*(*node).shared;
                let next = s.request.load(Acquire);
                let st = (*node).audio.get();
                if next == (*st).seen {
                    continue;
                }
                // A node of a group's block waits in the pass for the sources rendered with it (RFC 0045's plugin groups).
                let waiting = s.fused[..s.fusedCount.min(MAX_FUSED) as usize].iter().any(|r| {
                    let source = if r.published == 0 && r.node < count { a.live[r.node as usize].load(Acquire) } else { std::ptr::null_mut() };
                    !source.is_null() && source != node && (*(*source).shared).request.load(Acquire) != (*(*source).audio.get()).seen
                });
                if waiting {
                    continue; // its sources render later in this pass, it in the next
                }
                (*st).seen = next;
                let rate = if s.sampleRate > 0.0 { s.sampleRate } else { rate };
                period = (1e9 * f64::from(s.frames.min(frames)) / rate) as i64;
                // A later wave of the same period does not move its start.
                let now = sys::steady_ns();
                if now - period_start > period / 2 {
                    period_start = now;
                }
                spin = (if n > 0 { spin } else { 0 }).max(s.spinNs.min(2_000_000));
                render::<H>(&*node, i, bell, &a.live, count);
                rendered[n] = node;
                n += 1;
            }
        }
        // After the blocks are handed back, so the system call is not in their round trips; once a pass.
        if n > 0 {
            if let (Some(from), Some(now)) = (started, sys::thread_usage()) {
                for &node in &rendered[..n] {
                    // SAFETY: rendered in this pass, still live (detach waits for the pass to end).
                    let s = unsafe { &*(*node).shared };
                    s.minorFaults.store(now[0] - from[0], Relaxed);
                    s.majorFaults.store(now[1] - from[1], Relaxed);
                    s.involuntarySwitches.store(now[2], Relaxed);
                }
            }
        }
        tsan::release(&a.passes);
        a.passes.fetch_add(1, AcqRel);
        if n > 0 {
            a.rendered.fetch_add(1, Relaxed);
            continue; // another node's block may have come meanwhile
        }
        if a.stop.load(Acquire) {
            return;
        }
        if spin != 0 && period_start != 0 {
            let due = period_start + period;
            let early = due - i64::from(spin) - sys::steady_ns();
            if early > 0 {
                sleep(rung, early, true);
            }
            let until = due + i64::from(spin);
            while bell.ring.load(Acquire) == rung && sys::steady_ns() < until {
                sys::relax();
            }
            if bell.ring.load(Acquire) != rung {
                continue;
            }
            spin = 0; // blocks stopped coming: no more spinning until they come again
        }
        sleep(rung, 1_000_000_000, false);
    }
}

/// ThreadSanitizer sees only instrumented code, and Rust's atomics are not: the handovers between the control and the audio
/// thread (a node published through `live`, a pass ended through `passes`) are told to it, or the audio thread's copies into a
/// block read to it as racing the mapping, and an unloaded plugin's buffers as freed under it. Only in a ThreadSanitizer build
/// (build.rs: OSCAIRN_TSAN), as the CLAP host's gate (clap-host/rust/src/host.rs, mod tsan). The worker host's locks
/// too (worker_host::Held).
pub(crate) mod tsan {
    #[cfg(oscairn_tsan)]
    extern "C" {
        fn __tsan_acquire(addr: *mut std::ffi::c_void);
        fn __tsan_release(addr: *mut std::ffi::c_void);
    }
    /// After a load that sees the other thread's store.
    #[inline(always)]
    pub fn acquire<T>(word: &T) {
        #[cfg(oscairn_tsan)]
        // SAFETY: ThreadSanitizer's runtime, linked into every binary of such a build, only records the address.
        unsafe {
            __tsan_acquire((word as *const T).cast_mut().cast())
        };
        let _ = word;
    }
    /// Before the store the other thread will see.
    #[inline(always)]
    pub fn release<T>(word: &T) {
        #[cfg(oscairn_tsan)]
        // SAFETY: as acquire.
        unsafe {
            __tsan_release((word as *const T).cast_mut().cast())
        };
        let _ = word;
    }
}

// ---- Describing a node (WorkerHost reads it in this order) ----

fn put_ports(w: &mut Writer, ports: &[Port]) {
    w.u32(ports.len() as u32);
    for p in ports {
        w.u32(p.id).str(p.name.as_bytes()).u32(p.channels).u32(p.flags);
    }
}
fn put_parameters(w: &mut Writer, params: &[Parameter]) -> Result<(), Failure> {
    if params.len() > MAX_PARAMETERS {
        return Err(Failure::runtime("Plugin has too many parameters for a worker"));
    }
    w.u32(params.len() as u32);
    for q in params {
        w.u32(q.id).str(q.name.as_bytes()).str(q.module.as_bytes()).f64(q.minimum).f64(q.maximum).f64(q.default_value);
        w.u32(q.flags).u32(q.widget).u32(q.priority).u32(q.range_high).u32(q.group).u32(q.role).u32(q.view).u32(q.field).u32(q.index);
        w.u32(q.algorithms.len() as u32);
        q.algorithms.iter().for_each(|a| {
            w.bytes(a);
        });
        w.u32(q.seconds.len() as u32);
        q.seconds.iter().for_each(|s| {
            w.f64(*s);
        });
    }
    Ok(())
}
/// The editor a plugin declares (oscairn.ui draft 6), the last part of a message: nothing for one that declares none.
fn put_editor(w: &mut Writer, editor: &Editor) {
    if *editor == Editor::default() {
        return;
    }
    w.u32(editor.tabs.len() as u32);
    for (id, parent, name) in &editor.tabs {
        w.u32(*id).u32(*parent).str(name.as_bytes());
    }
    w.u32(editor.params.len() as u32);
    for (id, tab, icons) in &editor.params {
        w.u32(*id).u32(*tab).str(icons);
    }
}
fn describe<const H: u8>(w: &mut Writer, host: &Instance) -> Result<(), Failure> {
    host.descriptor(|d| {
        for s in [&d.path, &d.id, &d.name, &d.vendor, &d.version, &d.description] {
            w.str(s.as_bytes());
        }
        w.u32(d.features.len() as u32);
        d.features.iter().for_each(|f| {
            w.str(f.as_bytes());
        });
        w.u32(d.lanes.len() as u32);
        d.lanes.iter().for_each(|(lane, name)| {
            w.u32(*lane).str(name.as_bytes());
        });
    });
    if hostile::mode::<H>() == hostile::PARAMETERS {
        w.u32(MAX_PARAMETERS as u32 + 1);
        for id in 0..=MAX_PARAMETERS as u32 {
            w.u32(id).str(b"gain").str(b"").f64(0.0).f64(1.0).f64(0.0);
            (0..11).for_each(|_| {
                w.u32(0); // flags, widget to index, then no algorithms and no times
            });
        }
    } else {
        host.parameters(|p| put_parameters(w, p))?;
    }
    if hostile::mode::<H>() == hostile::CHANNELS || hostile::mode::<H>() == hostile::SECOND && w.0[..4] != [0; 4] {
        for channels in [u32::MAX, 1] {
            w.u32(1).u32(0).str(b"").u32(channels).u32(0); // one port (id, name, channels, flags) a side
        }
    } else {
        host.ports(true, |p| put_ports(w, p));
        host.ports(false, |p| put_ports(w, p));
    }
    let notes = host.note_input_ports();
    w.u32(notes).u32(host.note_output_ports());
    (0..notes).for_each(|i| {
        w.u8(u8::from(host.uses_clap_notes(i)));
    });
    w.u8(u8::from(host.supports_state())).u32(host.sound_context_capacity()).u8(u8::from(host.effect_resources().is_some()));
    w.u8(u8::from(host.has_window()));
    w.u8(u8::from(host.prepares_snapshots())).u8(u8::from(host.rings_out())).u8(u8::from(host.saves_sounds())).u32(host.context_bus_count());
    w.u8(u8::from(host.voice_budget())).u8(u8::from(host.honors_volume()));
    w.u8(u8::from(host.takes_sysex())).u8(u8::from(host.emits_sysex()));
    w.u8(host.wants_events() as u8);
    host.descriptor(|d| put_editor(w, &d.editor));
    Ok(())
}
fn channels(host: &Instance, input: bool) -> u32 {
    host.ports(input, |p| p.iter().map(|p| p.channels).sum())
}
fn bytes_of<T>(v: &T) -> &[u8] {
    // SAFETY: plain old data, read as its bytes.
    unsafe { std::slice::from_raw_parts((v as *const T).cast::<u8>(), size_of::<T>()) }
}
// Where the fields of the structs a reply carries whole end: their tail padding is sent as zeros (a value moved in Rust keeps no
// padding bytes, which would otherwise be whatever the stack held).
pub(super) const EFFECT_RESOURCES_FIELDS: usize = std::mem::offset_of!(oscairn_clap_sys::oscairn_effect_resources_t, tail_active) + 1;
pub(super) const SOUND_CONTEXT_FIELDS: usize = std::mem::offset_of!(oscairn_clap_sys::oscairn_sound_context_info_t, idle) + 1;
fn padded<T>(v: &T, fields: usize) -> Vec<u8> {
    let mut b = bytes_of(v).to_vec();
    b[fields..].fill(0);
    b
}

// ---- The control thread ----

struct Worker<const H: u8> {
    socket: Socket,
    engine: Box<Engine>,
    nodes: Vec<Option<Box<Node>>>, // by index; None once destroyed, the index then given to the next node
    audio: Arc<Audio>,
    audio_thread: fn(Arc<Audio>), // audio::<H>: the plugin worker's, or a hostile test worker's
    thread: Option<std::thread::JoinHandle<()>>,
    rate: f64,
    frames: u32,
    offline: bool,
}

fn failure(e: String) -> Failure {
    Failure::runtime(e)
}

impl<const H: u8> Worker<H> {
    fn vacant(&self) -> u32 {
        self.nodes.iter().position(Option::is_none).unwrap_or(self.nodes.len()) as u32
    }
    fn node(&self, i: u32) -> Result<&Node, Failure> {
        self.nodes.get(i as usize).and_then(|n| n.as_deref()).ok_or_else(|| Failure::runtime("No such plugin node"))
    }
    fn reply(&self, w: &Writer) -> Result<(), Failure> {
        let mut m = vec![DONE];
        m.extend_from_slice(&w.0);
        send(self.socket, &m).map_err(failure)
    }
    fn assets(&self) -> oscairn_clap_host::oscairn_clap_assets {
        oscairn_clap_host::oscairn_clap_assets {
            context: (&*self.engine as *const Engine).cast_mut().cast(),
            resolve: Some(resolve),
            library_root: Some(library_root),
            create: Some(create),
            resolve_sample: Some(resolve_sample),
            items_context: (&*self.engine as *const Engine).cast_mut().cast(),
            items: Some(items),
        }
    }
    /// Replies with the node's index and description, then maps the shared block the engine sends for it, if any, and
    /// hands it to the audio thread.
    fn attach(&mut self, host: Instance) -> Result<(), Failure> {
        let index = self.vacant();
        if index as usize >= MAX_NODES {
            return Err(Failure::runtime("Too many plugins in one worker"));
        }
        host.set_assets(Some(self.assets()));
        let mut w = Writer::default();
        w.u32(index);
        describe::<H>(&mut w, &host)?;
        self.reply(&w)?;
        let revision = host.revision();
        let mut r = Reader::new(receive(self.socket).map_err(failure)?);
        let state = AudioState {
            inputs: Vec::new(),
            outputs: Vec::new(),
            outputs_no_ctx: Vec::new(),
            ids: Vec::new(),
            reported: 0,
            seen: 0,
            last_out: Vec::new(),
            guarded_out: Vec::new(),
            faded_for: 0,
            published: 0,
            guarded: false,
            unguarded: false,
            sizes: [0; 3],
        };
        let mut n = Box::new(Node {
            host,
            shared: std::ptr::null_mut(),
            bytes: 0,
            done: 0,
            revision: Cell::new(revision),
            reread: Cell::new(0),
            audio: UnsafeCell::new(state),
        });
        if r.u8().map_err(failure)? != 0 {
            let fd = sys::receive_descriptor(self.socket).map_err(failure)?;
            hostile::keep_block::<H>(fd);
            n.done = sys::receive_event(self.socket).map_err(failure)?; // its done's event, which the engine sends after the block
            let extra_out = n.host.context_bus_count().saturating_mul(2) + if n.host.rings_out() { 4 } else { 0 };
            let least = shared_bytes(channels(&n.host, true), channels(&n.host, false) + extra_out, self.frames);
            let (memory, bytes) = sys::map_shared(fd, least, "Shared memory is too small").map_err(failure)?;
            dirty_pages(memory, bytes); // before the audio thread writes it (the engine waits for this reply)
            let s = memory.cast::<Shared>();
            // SAFETY: mapped, at least a header long.
            let sh = unsafe { &*s };
            let audio_bytes = audio_end(sh.inputChannels, sh.outputChannels, sh.maxFrames);
            if audio_bytes > bytes {
                MAPPED[index as usize].store(std::ptr::null_mut(), SeqCst);
                sys::unmap(memory, bytes);
                return Err(Failure::runtime("Shared memory is too small for its audio planes"));
            }
            // Its SysEx pools where the engine put them: inside the block, after its audio.
            for at in [sh.inputPool, sh.outputPool] {
                if at != 0
                    && ((at as usize) < audio_bytes
                        || at % 8 != 0
                        || at as usize + size_of::<SysexPool>() > bytes)
                {
                    MAPPED[index as usize].store(std::ptr::null_mut(), SeqCst);
                    sys::unmap(memory, bytes);
                    return Err(Failure::runtime("Shared memory's SysEx pools are out of place"));
                }
            }
            MAPPED[index as usize].store(s, SeqCst);
            n.shared = s;
            n.bytes = bytes;
            // SAFETY: the block's wake word, mapped until detach clears the mirror before unmapping.
            unsafe { n.host.mirror_wake(&sh.wake) };
            n.publish();
            let ids = n.host.parameters(|p| p.iter().take(sh.parameterCount as usize).map(|q| q.id).collect());
            let reported = n.host.parameter_reports();
            n.reread.set(n.host.value_rescans());
            let st = n.audio.get_mut();
            st.ids = ids;
            st.reported = reported;
            // SAFETY: the block's planes, within it (its sizes checked against the plugin's above).
            unsafe {
                st.inputs = (0..sh.inputChannels).map(|c| plane(s, c).cast_const()).collect();
                st.outputs = (0..sh.outputChannels).map(|c| plane(s, sh.inputChannels + c)).collect();
            }
            st.outputs_no_ctx = st.outputs.clone();
            let ctx_end = sh.outputChannels.saturating_sub(sh.ringOutChannels) as usize;
            let ctx_start = ctx_end.saturating_sub(sh.contextBusChannels as usize);
            for slot in st.outputs_no_ctx.get_mut(ctx_start..ctx_end).into_iter().flatten() {
                *slot = std::ptr::null_mut();
            }
            st.last_out = vec![0.0; sh.outputChannels as usize];
            st.guarded_out = vec![0.0; sh.outputChannels as usize * sh.maxFrames as usize];
            st.published = sh.published;
            st.sizes = [sh.maxFrames, sh.inputChannels, sh.outputChannels];
            st.seen = sh.done.load(Acquire); // a request may already be waiting
        }
        if index as usize == self.nodes.len() {
            self.nodes.push(None);
        }
        let shared = !n.shared.is_null();
        let p: *mut Node = &mut *n;
        self.nodes[index as usize] = Some(n);
        // Published at a block boundary: the audio thread takes it at its next pass.
        if shared {
            tsan::release(&self.audio.live[index as usize]);
            self.audio.live[index as usize].store(p, Release);
            if self.audio.count.load(Relaxed) <= index {
                self.audio.count.store(index + 1, Release);
            }
        }
        self.reply(&Writer::default())
    }
    /// Takes a node from the audio thread, waiting out any pass that may still be using it, then unloads it.
    fn detach(&mut self, index: u32) {
        let Some(n) = self.nodes.get_mut(index as usize).and_then(Option::take) else { return };
        let (memory, bytes) = (n.shared, n.bytes);
        if !memory.is_null() {
            self.audio.live[index as usize].store(std::ptr::null_mut(), SeqCst);
            let pass = self.audio.passes.load(SeqCst);
            if pass & 1 == 1 {
                while self.audio.passes.load(Acquire) == pass {
                    std::thread::yield_now();
                }
            }
            tsan::acquire(&self.audio.passes); // the pass that used it, ended
            MAPPED[index as usize].store(std::ptr::null_mut(), SeqCst);
            // SAFETY: clearing the mirror.
            unsafe { n.host.mirror_wake(std::ptr::null()) };
        }
        drop(n); // the plugin unloaded first: none of its threads can set the wake word once unmapped
        if !memory.is_null() {
            sys::unmap(memory.cast(), bytes);
        }
    }
    fn stop_all(&mut self) {
        if let Some(t) = self.thread.take() {
            self.audio.stop.store(true, Release);
            // SAFETY: the doorbell, mapped for the process's life.
            let bell = unsafe { &*self.audio.bell.load(Acquire) };
            bell.ring.fetch_add(1, SeqCst);
            sys::wake(&bell.ring, self.audio.ring.load(Acquire));
            let _ = t.join();
        }
        for i in 0..self.nodes.len() as u32 {
            self.detach(i);
        }
        self.nodes.clear();
    }
    fn bell(&self) -> Option<&Doorbell> {
        // SAFETY: mapped at Init for the process's life.
        unsafe { self.audio.bell.load(Acquire).as_ref() }
    }
    fn serving(&self, node: u32) {
        self.engine.node.set(node);
        if let Some(b) = self.bell() {
            b.serving.store(node, Relaxed);
        }
    }

    /// One request. Ok(true): shut down.
    fn serve(&mut self, r: &mut Reader) -> Result<bool, Failure> {
        let op = r.u8().map_err(failure)?;
        // The worker's rate, block and mode, then its doorbell (a descriptor); its audio thread starts.
        if op == INIT {
            let fd = sys::receive_descriptor(self.socket).map_err(failure)?;
            let ring = sys::receive_event(self.socket).map_err(failure)?; // the doorbell's event
            let memory = sys::map_part(fd, size_of::<Doorbell>(), "Cannot map the worker's doorbell").map_err(|e| {
                sys::close_event(ring);
                failure(e)
            })?;
            if self.thread.is_some() {
                sys::close_event(ring);
                sys::unmap(memory, size_of::<Doorbell>());
                return Err(Failure::runtime("Worker already started"));
            }
            self.audio.ring.store(ring, Release);
            dirty_pages(memory, size_of::<Doorbell>());
            self.rate = r.f64().map_err(failure)?;
            self.frames = r.u32().map_err(failure)?;
            self.offline = r.u8().map_err(failure)? != 0;
            self.audio.rate.store(self.rate.to_bits(), Relaxed);
            self.audio.frames.store(self.frames, Relaxed);
            self.audio.bell.store(memory.cast(), Release);
            FAULT_BELL.store(memory.cast(), SeqCst);
            let a = self.audio.clone();
            // plugin_host.h's threadStack (512 KiB), which applyMemoryPolicy gives the C++ worker's threads: Rust sets its own size.
            let audio = self.audio_thread;
            let thread = std::thread::Builder::new().stack_size(512 << 10).spawn(move || audio(a));
            self.thread = Some(thread.map_err(|e| Failure::runtime(e.to_string()))?);
            self.reply(&Writer::default())?;
            return Ok(false);
        }
        if op == LOAD {
            if self.bell().is_none() {
                return Err(Failure::runtime("Worker not started"));
            }
            let (path, id, room) = (r.str().map_err(failure)?, r.str().map_err(failure)?, r.u64().map_err(failure)?);
            self.serving(self.vacant());
            let host = load(&path, &id, self.rate, self.frames, self.offline, room, Some(self.assets()))?;
            self.attach(host)?;
            return Ok(false);
        }
        if op == SHUTDOWN {
            self.stop_all();
            self.reply(&Writer::default())?;
            return Ok(true);
        }
        let index = r.u32().map_err(failure)?;
        self.node(index)?;
        self.serving(if op == CREATE_EFFECT_CONTEXT { self.vacant() } else { index });
        // SAFETY: boxed, so unmoved, and alive until detach(index), after which this request touches it no more.
        let n: &Node = unsafe { &*(self.node(index)? as *const Node) };
        let host = &n.host;
        let mut w = Writer::default();
        let f = |e: String| Failure::runtime(e);
        match op {
            SERVICE => {
                host.service();
                n.publish();
                let mut events = Vec::new();
                while events.len() < 4096 {
                    let Some(e) = host.pop_output() else { break };
                    events.push(e);
                }
                w.u32(events.len() as u32);
                events.iter().for_each(|e| {
                    w.bytes(&e.bytes);
                });
                // Values read again with no events (a values rescan): 1, which the engine then compares.
                let reread = host.value_rescans();
                w.u8(u8::from(reread != n.reread.get()));
                // An info rescan, which the plugin's host takes in service: the new info follows.
                let revision = host.revision();
                w.u8(u8::from(revision != n.revision.get()));
                if revision != n.revision.get() {
                    host.parameters(|p| put_parameters(&mut w, p))?;
                    host.descriptor(|d| put_editor(&mut w, &d.editor));
                }
                n.reread.set(reread);
                n.revision.set(revision);
            }
            // Published at once, so the engine reads the new value right after setting it, as in the engine.
            SET_PARAMETER => {
                let (id, v) = (r.u32().map_err(f)?, r.f64().map_err(f)?);
                w.u8(u8::from(host.set_parameter(id, v)));
                n.publish();
            }
            GESTURE => {
                let (id, begin) = (r.u32().map_err(f)?, r.u8().map_err(f)? != 0);
                w.u8(u8::from(host.parameter_gesture(id, begin)));
            }
            EVENT => {
                let mut e = Event::default();
                e.bytes.copy_from_slice(r.bytes(64).map_err(f)?);
                w.u8(u8::from(host.send_event(&e)));
            }
            PARAMETER_TEXT if hostile::mode::<H>() == hostile::FLOOD => {
                let mut ask = Writer::default();
                ask.u32(index).u8(0);
                while self.engine.ask(RESERVE, &ask).is_ok() {}
                return Err(Failure::runtime("The engine stopped answering"));
            }
            #[cfg(unix)]
            PARAMETER_TEXT if matches!(hostile::mode::<H>(), hostile::FORK | hostile::HANG) => {
                let started = std::process::Command::new("sleep").arg("60").spawn();
                if hostile::mode::<H>() == hostile::HANG {
                    loop {
                        std::thread::park();
                    }
                }
                w.str(started.map_or_else(|e| e.to_string(), |c| c.id().to_string()).as_bytes());
            }
            MEMORY if hostile::mode::<H>() == hostile::NO_MEMORY => return Err(Failure::runtime("No memory declaration")),
            PARAMETER_TEXT if hostile::mode::<H>() == hostile::TRICKLE => {
                sys::write_all(self.socket, &1000u32.to_ne_bytes()).map_err(failure)?;
                while sys::write_all(self.socket, &[DONE]).is_ok() {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                return Err(Failure::runtime("The engine stopped listening"));
            }
            PARAMETER_TEXT if hostile::mode::<H>() == hostile::DRIP => {
                let mut ask = Writer::default();
                ask.u32(index).u8(0);
                loop {
                    let until = sys::steady_ns() + 700_000_000; // busy, so the engine sees it making progress
                    while sys::steady_ns() < until {}
                    if self.engine.ask(RESERVE, &ask).is_err() {
                        return Err(Failure::runtime("The engine stopped answering"));
                    }
                }
            }
            PARAMETER_TEXT if hostile::mode::<H>() == hostile::DEAF => {
                let mut ask = Writer::default();
                ask.u32(index).u8(0);
                let m = [&[RESERVE][..], &ask.0].concat();
                while send(self.socket, &m).is_ok() {}
                return Err(Failure::runtime("The engine stopped listening"));
            }
            PARAMETER_TEXT if hostile::mode::<H>() == hostile::ASSET => {
                let files = std::env::var("OSCAIRN_TEST_HOSTILE_ASSETS").unwrap_or_default();
                let answers: Vec<String> = files
                    .split('\n')
                    .map(|file| match self.engine.ask(CREATE_ASSET, Writer::default().str(file.as_bytes())) {
                        Ok(_) => "made".to_string(),
                        Err(e) => e,
                    })
                    .collect();
                w.str(answers.join("\n").as_bytes());
            }
            PARAMETER_TEXT if matches!(hostile::mode::<H>(), hostile::ASSET_GROW | hostile::ASSET_FIFO | hostile::ASSET_LINK) => {
                let way = hostile::mode::<H>();
                let files = std::env::var("OSCAIRN_TEST_HOSTILE_ASSETS").unwrap_or_default();
                let files: Vec<&str> = files.split('\n').collect();
                let (stop, thread) = hostile::meddle(way, &files);
                let ask = || self.engine.ask(CREATE_ASSET, Writer::default().str(files[0].as_bytes()));
                let answer = if way == hostile::ASSET_GROW {
                    ask().map_or_else(|e| e, |_| "made".to_string())
                } else {
                    let (until, mut made, mut refused) = (sys::steady_ns() + 300_000_000, 0, 0);
                    while sys::steady_ns() < until && made + refused < 20_000 {
                        if ask().is_ok() {
                            made += 1
                        } else {
                            refused += 1
                        }
                    }
                    format!("made {made} refused {refused}")
                };
                stop.store(true, Relaxed);
                if let Some(t) = thread {
                    let _ = t.join();
                }
                w.str(answer.as_bytes());
            }
            PARAMETER_TEXT => {
                let id = r.u32().map_err(f)?;
                w.str(&host.parameter_text(id, r.f64().map_err(f)?));
            }
            SAVE_STATE => host.save_state(&r.str().map_err(f)?)?,
            LOAD_STATE => {
                host.load_state(&r.str().map_err(f)?)?;
                n.publish();
            }
            SAVE_SNAPSHOT => host.save_snapshot(&r.str().map_err(f)?)?,
            LOAD_SNAPSHOT => {
                host.load_snapshot(&r.str().map_err(f)?)?;
                n.publish();
            }
            CREATE_EFFECT_CONTEXT => {
                let context = host.effect_context()?;
                self.attach(context)?;
                return Ok(false);
            }
            DESTROY_NODE => self.detach(index),
            EFFECT_RESOURCES => {
                let res = host.effect_resources();
                w.u8(u8::from(res.is_some()));
                if let Some(res) = &res {
                    w.bytes(&padded(res, EFFECT_RESOURCES_FIELDS));
                }
            }
            SOUND_CONTEXTS => {
                let contexts = host.sound_contexts();
                w.u32(contexts.len() as u32);
                contexts.iter().for_each(|c| {
                    w.bytes(&padded(c, SOUND_CONTEXT_FIELDS));
                });
            }
            PREPARE_SOUND => {
                let name = r.str().map_err(f)?;
                let count = r.count(12).map_err(f)?;
                let mut values = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    values.push(oscairn_clap_sys::oscairn_sound_parameter_t { id: r.u32().map_err(f)?, value: r.f64().map_err(f)? });
                }
                let mut s = || r.str().map_err(f);
                let (state, preset, sfz, library, directory) = (s()?, s()?, s()?, s()?, s()?);
                w.u32(host.prepare_sound(&name, &values, &state, &preset, &sfz, &library, &directory)?);
                n.publish();
            }
            SELECT_SOUND => {
                let (id, channel) = (r.u32().map_err(f)?, r.u32().map_err(f)? as i16);
                w.u8(u8::from(host.select_sound(id, channel)?));
            }
            DISCARD_SOUND => {
                let id = r.u32().map_err(f)?;
                let _cut = r.u8().map_err(f)?; // the Rust host's discard takes no cut (ClapHost ignored it)
                w.u8(u8::from(host.discard_sound(id)?));
            }
            CHOKE_RETIRING => {
                w.u8(u8::from(host.choke_retiring()));
            }
            PREPARE_SNAPSHOT => {
                for id in host.prepare_snapshot(&r.str().map_err(f)?)? {
                    w.u32(id);
                }
                n.publish();
            }
            SAVE_SOUND => {
                let id = r.u32().map_err(f)?;
                host.save_sound(id, &r.str().map_err(f)?)?;
            }
            SOUND_VALUES => {
                let values = host.sound_values(r.u32().map_err(f)?);
                w.u32(values.len() as u32);
                values.iter().for_each(|v| {
                    w.u32(v.id).f64(v.value);
                });
            }
            // Presets are not listed here: the engine's side lists them through the isolated scan helper.
            LOAD_PRESET => {
                host.load_preset(&r.str().map_err(f)?)?;
                n.publish();
            }
            ASSET_DEPENDENCIES => {
                let refs = host.asset_dependencies()?;
                w.u32(refs.len() as u32);
                refs.iter().for_each(|(library, path, sha256, optional)| {
                    w.str(library.as_bytes()).str(path.as_bytes()).str(sha256.as_bytes()).u8(u8::from(*optional));
                });
            }
            HAS_ITEM_CHOICE => {
                w.u8(u8::from(host.has_item_choice()));
            }
            SET_ITEM => {
                let picker = r.str().map_err(f)?;
                let type_ = r.str().map_err(f)?;
                let has_item = r.u8().map_err(f)? != 0;
                let item = if has_item {
                    let fields = (0..6).map(|_| r.raw()).collect::<Result<Vec<_>, _>>().map_err(f)?;
                    let version = r.u32().map_err(f)?;
                    let mut it = oscairn_clap_sys::oscairn_item_t::default();
                    let slots: [&mut [c_char]; 6] = [&mut it.type_, &mut it.id, &mut it.name, &mut it.sha256, &mut it.library, &mut it.path];
                    if fields.iter().zip(&slots).any(|(v, slot)| v.len() >= slot.len() || v.contains(&0)) {
                        return Err(Failure::invalid("Invalid item choice field"));
                    }
                    for (v, slot) in fields.iter().zip(slots) {
                        put(slot.as_mut_ptr(), slot.len(), v);
                    }
                    it.version = version;
                    Some(it)
                } else {
                    None
                };
                host.set_item(&picker, &type_, item.as_ref())?;
            }
            GET_ITEM => {
                let picker = r.str().map_err(f)?;
                match host.get_item(&picker)? {
                    Some((id, sha256)) => {
                        w.u8(1).str(id.as_bytes()).str(sha256.as_bytes());
                    }
                    None => {
                        w.u8(0);
                    }
                }
            }
            WIDGET_FEED => {
                let name = r.str().map_err(f)?;
                let known = if r.u8().map_err(f)? != 0 { Some(r.u32().map_err(f)?) } else { None };
                match host.widget_feed(&name, known) {
                    None => {
                        w.u8(0);
                    }
                    Some((revision, None)) => {
                        w.u8(1).u32(revision);
                    }
                    Some((revision, Some(values))) => {
                        w.u8(2).u32(revision).u32(values.len() as u32);
                        for v in &values {
                            w.bytes(&v.to_ne_bytes());
                        }
                    }
                }
            }
            UI_CHANNELS => {
                let all = host.ui_channels();
                w.u32(all.len() as u32);
                for c in &all {
                    let flags = u8::from(c.to_ui) | u8::from(c.queue) << 1 | u8::from(c.floats) << 2;
                    w.str(c.name.as_bytes()).u8(flags).u32(c.max_size).u32(c.max_rate).u64(c.written).u64(c.dropped).u64(c.delivered);
                }
            }
            UI_READ => match host.ui_read(&r.str().map_err(f)?) {
                None => {
                    w.u8(0);
                }
                Some((floats, messages)) => {
                    w.u8(1).u8(u8::from(floats)).u32(messages.len() as u32);
                    for m in &messages {
                        w.str(m);
                    }
                }
            },
            UI_SEND => {
                let name = r.str().map_err(f)?;
                match host.ui_send(&name, &r.raw().map_err(f)?) {
                    Ok(()) => {
                        w.u8(0);
                    }
                    Err(why) => {
                        w.u8(1).str(why.text().as_bytes());
                    }
                }
            }
            MEMORY => {
                let declared = host.declared_memory();
                w.u8(u8::from(declared.is_some()));
                if let Some(d) = &declared {
                    w.bytes(bytes_of(d));
                }
            }
            SET_MEMORY_ROOM => host.set_memory_room(r.u64().map_err(f)?),
            ACTIVE_OUTPUTS => host.set_active_outputs(r.u64().map_err(f)?),
            WINDOW => {
                let show = r.u8().map_err(f)? != 0;
                host.show_window(show, &r.str().map_err(f)?)?;
                WINDOWS.store(WINDOWS.load(Relaxed) || show, Relaxed);
            }
            RESET => {
                w.u8(u8::from(host.reset()));
            }
            RECONFIGURE => {
                let rate = r.f64().map_err(f)?;
                // The rendering mode after the rate: a change of that alone.
                if r.at < r.data.len() {
                    let offline = r.u8().map_err(f)? != 0;
                    self.node(index)?.host.set_offline(offline)?;
                } else {
                    self.rate = rate; // and the plugins loaded later load at it
                    self.node(index)?.host.reconfigure(rate, self.frames)?;
                }
            }
            _ => return Err(Failure::runtime("Unknown worker request")),
        }
        self.reply(&w)?;
        Ok(false)
    }
}
/// A plugin window opened here: from then on the platform's window events run between requests.
static WINDOWS: AtomicBool = AtomicBool::new(false);

/// oscairn::loadPlugin in a worker, which hosts the plugin itself.
fn load(path: &str, id: &str, rate: f64, frames: u32, offline: bool, room: u64, assets: Option<oscairn_clap_host::oscairn_clap_assets>) -> Result<Instance, Failure> {
    if path.contains('\0') || id.contains('\0') {
        return Err(Failure::invalid("Plugin path and ID must not contain NUL bytes"));
    }
    let source = std::path::Path::new(path);
    if source.extension().is_some_and(|e| e == "lv2") {
        // LV2 plugins load in the engine's process (oscairn::loadPlugin never places one in a worker).
        return Err(Failure::runtime("LV2 support is disabled; build with -DOSCAIRN_LV2=ON"));
    }
    Instance::load_with_assets(path, id, rate, frames, offline, room, assets)
}

/// Serves the engine on `socket` until it shuts the worker down or the connection ends (Worker.cpp's run).
fn run<const H: u8>(socket: Socket, slot: i32, audio_thread: fn(Arc<Audio>)) -> c_int {
    CONTROL_THREAD.store(sys::current_thread_id(), SeqCst);
    sys::on_crash(crashed, mark);
    #[cfg(unix)] // Windows ends it with the engine's Job Object
    sys::end_with_engine(socket);
    let audio = Arc::new(Audio {
        bell: AtomicPtr::new(std::ptr::null_mut()),
        ring: AtomicUsize::new(0),
        live: [const { AtomicPtr::new(std::ptr::null_mut()) }; MAX_NODES],
        count: AtomicU32::new(0),
        passes: AtomicU32::new(0),
        rendered: AtomicU32::new(0),
        stop: AtomicBool::new(false),
        rate: AtomicU64::new(48000f64.to_bits()),
        frames: AtomicU32::new(0),
        slot,
    });
    let mut worker = Worker::<H> {
        socket,
        engine: Box::new(Engine { socket, node: Cell::new(NONE), listening: Cell::new(false) }),
        nodes: Vec::new(),
        audio,
        audio_thread,
        thread: None,
        rate: 48000.0,
        frames: 0,
        offline: false,
    };
    // SAFETY: the engine context outlives every plugin (stop_all unloads them before it is dropped); cleared at the end.
    unsafe { oscairn_clap_host::services::observe_activations(Some(activating), (&*worker.engine as *const Engine).cast_mut().cast()) };
    let mut refreshed = 0u32; // audio.rendered when the values were last refreshed
    loop {
        // A plugin's values change in its blocks and in requests (each refreshes them after it). While its audio thread
        // renders, they are copied every 10 ms; with no block rendered since the last copy this thread sleeps until the
        // engine asks.
        let rendered = worker.audio.rendered.load(Relaxed);
        let windows = WINDOWS.load(Relaxed);
        let mut ready = sys::poll_in(
            socket,
            if windows {
                0
            } else if rendered != refreshed {
                10
            } else {
                -1
            },
        );
        if ready == Ok(0) && windows {
            ready = if oscairn_clap_host::run_window_events(socket as c_int, 10) { sys::poll_in(socket, 0) } else { sys::poll_in(socket, 10) };
        }
        match ready {
            Ok(0) => {
                if windows {
                    worker.nodes.iter().flatten().for_each(|n| n.host.service_window());
                }
                if rendered != refreshed {
                    refreshed = rendered;
                    worker.nodes.iter().flatten().for_each(|n| n.publish());
                }
                continue;
            }
            Err(true) => continue, // EINTR
            Err(false) => break,
            Ok(_) => {}
        }
        let Ok(message) = receive(socket) else { break };
        let mut r = Reader::new(message);
        worker.engine.listening.set(true);
        let served = worker.serve(&mut r);
        worker.engine.listening.set(false);
        worker.serving(NONE); // this request only
        match served {
            Ok(true) => {
                // SAFETY: clearing the observer.
                unsafe { oscairn_clap_host::services::observe_activations(None, std::ptr::null_mut()) };
                return 0;
            }
            Ok(false) => {}
            Err(e) => {
                let kind = if e.kind == oscairn_clap_host::INVALID_ARGUMENT { INVALID } else { FAILED };
                let mut m = vec![kind];
                m.extend_from_slice(e.message.as_bytes());
                if send(socket, &m).is_err() {
                    break;
                }
            }
        }
    }
    worker.stop_all();
    // SAFETY: clearing the observer.
    unsafe { oscairn_clap_host::services::observe_activations(None, std::ptr::null_mut()) };
    #[cfg(unix)] // no engine is left to end what the plugins started
    sys::end_group();
    0
}

/// oscairn-plugin-worker FD [MEMORY_LIMIT [SLOT [USER FOLDER]]]: hosts plugins for an engine connected on socket FD (RFC
/// 0010); on Windows (RFC 0041) FD is the path the engine listens at for this worker instead. worker_main.cpp's main. A root
/// engine gives the ID of the USER to run as, any other its own; FOLDER is the worker's home and temporary folder (Linux, #648). `sanitized`: the
/// program runs under a sanitizer, which needs its address space unbounded.
///
/// # Safety
/// argv holds argc NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn oscairn_plugin_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    // SAFETY: the caller's.
    unsafe { main::<{ hostile::NONE }>(argc, argv, sanitized) }
}
/// The test workers' entries (hostile.rs): the plugin worker, wrong on purpose in one way each.
///
/// # Safety
/// As oscairn_plugin_worker_main.
#[no_mangle]
pub unsafe extern "C" fn oscairn_size_hostile_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    // SAFETY: the caller's.
    unsafe { main::<{ hostile::SIZES }>(argc, argv, sanitized) }
}
/// # Safety
/// As oscairn_plugin_worker_main.
#[no_mangle]
pub unsafe extern "C" fn oscairn_hostile_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    // SAFETY: the caller's.
    unsafe { main::<{ hostile::REPORT }>(argc, argv, sanitized) }
}
/// # Safety
/// As oscairn_plugin_worker_main.
#[no_mangle]
pub unsafe extern "C" fn oscairn_stalling_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    hostile::read_stall();
    // SAFETY: the caller's.
    unsafe { main::<{ hostile::STALL }>(argc, argv, sanitized) }
}
/// # Safety
/// As oscairn_plugin_worker_main.
#[no_mangle]
pub unsafe extern "C" fn oscairn_protocol_hostile_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    hostile::read_mode();
    // SAFETY: the caller's.
    unsafe { main::<{ hostile::PROTOCOL }>(argc, argv, sanitized) }
}
/// # Safety
/// As oscairn_plugin_worker_main.
unsafe fn main<const H: u8>(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int {
    sys::ignore_tick_signal();
    if !(2..=4).contains(&argc) && argc != 6 {
        return 2;
    }
    // SAFETY: the caller's.
    let arg = |i: c_int| unsafe { CStr::from_ptr(*argv.add(i as usize)) }.to_string_lossy().into_owned();
    let number = |s: &str| s.trim().parse::<i64>().unwrap_or(0);
    let slot = if argc >= 4 { number(&arg(3)) as i32 } else { -1 }; // RFC 0045: its slot over the workers' audio cores
    sys::prepare();
    #[cfg(target_os = "linux")]
    if argc >= 3 && !sanitized {
        // The engine's supervisor enforces the memory limit on resident memory; Linux also enforces address space, which runs
        // well above it, so four times the limit: a backstop for allocations faster than the supervisor.
        let limit = arg(2).trim().parse::<u64>().unwrap_or(0);
        if limit != 0 {
            sys::limit_address_space(limit);
        }
    }
    let _ = sanitized;
    sys::disable_transparent_huge_pages("oscairn-plugin-worker"); // before the memory is locked or allocated
                                                                  // RFC 0025: locked at instrument and above; a committed plugin's worker after the apps in the out-of-memory order.
    let missed = sys::apply_memory_policy(OOM_SCORE);
    if !missed.is_empty() && std::env::var_os("OSCAIRN_RELIABILITY").is_some() {
        eprintln!("oscairn-plugin-worker: {missed}");
    }
    // Last of what root may do, before a plugin is loaded or a thread started: from here on the worker's own user, sandboxed.
    #[cfg(target_os = "linux")]
    if argc == 6 {
        use oscairn_clap_host::isolated;
        extern "C" {
            fn geteuid() -> u32;
        }
        let (user, folder) = (number(&arg(4)) as u32, arg(5));
        // SAFETY: no arguments. Root's plugins get a user of their own, any other engine's keep its.
        let engine = unsafe { geteuid() };
        if if engine == 0 { !isolated::PLUGIN_USERS.contains(&user) } else { user != engine } {
            return 2;
        }
        // A sanitizer's runtime needs calls the sandbox refuses (ptrace, for its leaks), and writes its report.
        let confined = if sanitized {
            isolated::drop_root(user, sys::AUDIO_PRIORITY as u64)
        } else {
            isolated::sandbox(user, sys::AUDIO_PRIORITY as u64, &[], Some(folder.as_ref()))
        };
        if let Err(e) = confined {
            eprintln!("oscairn-plugin-worker: {e}");
            return 2;
        }
        if let Some(home) = std::env::var_os("HOME").filter(|_| std::env::var_os("XAUTHORITY").is_none()) {
            std::env::set_var("XAUTHORITY", std::path::Path::new(&home).join(".Xauthority")); // where Xlib looks, for a plugin's window
        }
        for name in ["HOME", "TMPDIR"] {
            std::env::set_var(name, &folder);
        }
        for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR"] {
            std::env::remove_var(name); // root's
        }
    }
    match sys::engine_socket(&arg(1)) {
        Ok(socket) => run::<H>(socket, slot, audio::<H>),
        Err(e) => {
            eprintln!("oscairn-plugin-worker: cannot reach the engine: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn audio_thread_masks() {
        use super::{audio_thread_mask, cpu_mask};
        assert_eq!(cpu_mask(Some("2-3")), 0b1100);
        assert_eq!(cpu_mask(Some("1,3")), 0b1010);
        assert_eq!(cpu_mask(Some("3-1")), 0);
        assert_eq!(cpu_mask(Some("x")), 0);
        assert_eq!(cpu_mask(Some("1-3")), 0b1110);
        assert_eq!(cpu_mask(Some("0,2,5-6")), 0b110_0101);
        assert_eq!(cpu_mask(Some("63")), 1 << 63);
        for malformed in ["", "1,", "64", "a"] {
            assert_eq!(cpu_mask(Some(malformed)), 0, "{malformed:?} is none");
        }
        assert_eq!(cpu_mask(None), 0);
        assert_eq!(audio_thread_mask(Some("0-3"), None, 2), 0b1111);
        assert_eq!(audio_thread_mask(None, Some("2-3"), 3), 0b1000);
        assert_eq!(audio_thread_mask(None, Some("2-3"), -1), 0b1100);
    }
}

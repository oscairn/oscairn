// SPDX-License-Identifier: AGPL-3.0-or-later
//! The worker host's calls for the C++ face (plugin-host/src/rust_worker_host.cpp, declared in worker_host.h): one per
//! PluginHost function the face does not answer from the node's description itself, and the module's free functions
//! (loadPluginInWorker and the rest). A call that can fail returns false (or -1) and leaves its failure for
//! oscairn_worker_host_error, as the Rust CLAP host's rust_clap_* calls do. Strings cross as bytes and a length.
use super::audio::GroupRoute;
use super::node::Node;
use super::{Calls, Error, R};
use crate::bindings::{clap_event_transport, oscairn_voice_budget_context_t, oscairn_voice_budget_importance_t};
use oscairn_clap_host::event::Event;
use oscairn_clap_host::oscairn_clap_statistics;
use oscairn_clap_sys::{oscairn_effect_resources_t, oscairn_memory_t, oscairn_sound_context_info_t, oscairn_sound_parameter_t, oscairn_voice_budget_note_t};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::Ordering::*;

pub type Keep = Option<unsafe extern "C" fn(to: *mut c_void, bytes: *const u8, size: usize)>;

thread_local! {
    static ERROR: RefCell<(c_int, Vec<u8>)> = const { RefCell::new((0, Vec::new())) };
}
const RUNTIME: c_int = 0;
const INVALID: c_int = 1;
fn failed(e: Error) {
    let kind = if matches!(e, Error::Invalid(_)) { INVALID } else { RUNTIME };
    ERROR.with(|f| {
        let mut f = f.borrow_mut();
        f.0 = kind;
        f.1 = e.text().as_bytes().to_vec();
        f.1.push(0);
    });
}
fn ok<T>(r: R<T>, out: impl FnOnce(T)) -> bool {
    match r {
        Ok(v) => {
            out(v);
            true
        }
        Err(e) => {
            failed(e);
            false
        }
    }
}
fn keep(to: Keep, context: *mut c_void, bytes: &[u8]) {
    if let Some(k) = to {
        // SAFETY: the face's callback and context, given bytes alive for the call.
        unsafe { k(context, bytes.as_ptr(), bytes.len()) };
    }
}
/// # Safety
/// p points at n bytes, or n is 0.
unsafe fn bytes<'a>(p: *const c_char, n: usize) -> &'a [u8] {
    if n == 0 {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts(p.cast(), n) }
    }
}
/// # Safety
/// The face's node, made by load or create_effect_context and not yet freed.
unsafe fn node<'a>(n: *const Node) -> &'a Node {
    // SAFETY: the caller's.
    unsafe { &*n }
}

/// The last failure on this thread: its text (valid until the next failing call on it) and its kind (0 runtime_error, 1
/// invalid_argument).
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_error(kind: *mut c_int) -> *const c_char {
    ERROR.with(|f| {
        let f = f.borrow();
        if !kind.is_null() {
            // SAFETY: the caller's.
            unsafe { *kind = f.0 };
        }
        if f.1.is_empty() {
            c"".as_ptr()
        } else {
            f.1.as_ptr().cast()
        }
    })
}
/// The face's calls, set once before the first load.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_init(calls: *const Calls) {
    if !calls.is_null() {
        // SAFETY: the caller's table, copied.
        super::set_calls(unsafe { *calls });
    }
}
/// loadPluginInWorker: the new node, or null (failed); with the placement policy's hosts and chain, whether its own-host list
/// names the plugin, and the calling thread's placement group.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oscairn_worker_host_load(
    program: *const c_char,
    program_size: usize,
    path: *const c_char,
    path_size: usize,
    id: *const c_char,
    id_size: usize,
    rate: f64,
    frames: u32,
    offline: bool,
    memory_limit: u64,
    memory_room: u64,
    hosts: u32,
    chain: bool,
    own: bool,
    group: *const c_char,
    group_size: usize,
    alone: bool,
    assets: *const oscairn_clap_host::oscairn_clap_assets,
) -> *mut Node {
    // SAFETY: the caller's strings and optional asset table (copied).
    let (program, path, id, group, assets) = unsafe { (bytes(program, program_size), bytes(path, path_size), bytes(id, id_size), bytes(group, group_size), assets.as_ref().copied()) };
    let program = String::from_utf8_lossy(program).into_owned();
    let place = super::Placement { hosts, chain, own, group, alone };
    match super::load_plugin(&program, path, id, rate, frames, offline, memory_limit, memory_room, &place, assets) {
        Ok(n) => Box::into_raw(n),
        Err(e) => {
            failed(e);
            std::ptr::null_mut()
        }
    }
}
/// The node's WorkerTiming, for the calls' record, starts, warm_up and count.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_bind(n: *const Node, timing: *mut c_void) {
    // SAFETY: the face's node.
    unsafe { node(n) }.timing.store(timing, SeqCst);
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_free(n: *mut Node) {
    if !n.is_null() {
        // SAFETY: the face's node, made by Box::into_raw.
        drop(unsafe { Box::from_raw(n) });
    }
}
/// The description the worker gave (the node's index left out), which the face reads as WorkerHost's constructor did.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_description(n: *const Node, to: Keep, context: *mut c_void) {
    // SAFETY: the face's node.
    keep(to, context, &unsafe { node(n) }.description);
}
/// The parameters as the worker last described them (readParameters' bytes), after a rescan.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_parameters(n: *const Node, to: Keep, context: *mut c_void) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.parameters_blob(), |b| keep(to, context, &b))
}

macro_rules! simple {
    ($name:ident, $method:ident, $ret:ty) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(n: *const Node) -> $ret {
            // SAFETY: the face's node.
            unsafe { node(n) }.$method()
        }
    };
}
simple!(oscairn_worker_host_parameter_revision, parameter_revision, u64);
simple!(oscairn_worker_host_value_revision, value_revision, u64);
simple!(oscairn_worker_host_service, service, ());
simple!(oscairn_worker_host_panic, panic, ());
simple!(oscairn_worker_host_asleep, asleep, bool);
simple!(oscairn_worker_host_was_reset, was_reset, bool);
simple!(oscairn_worker_host_events_kept, events_kept, bool);
simple!(oscairn_worker_host_handed, handed, bool);
simple!(oscairn_worker_host_cpu_seconds, cpu_seconds, f64);
simple!(oscairn_worker_host_resident_bytes, resident_bytes, u64);
simple!(oscairn_worker_host_worker_pid, worker_pid, i64);
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_one_block_late(n: *const Node) -> bool {
    // SAFETY: the face's node.
    unsafe { node(n) }.audio().extra
}
/// The worker process's audio thread, shared in a plugin host (lane).
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_lane(n: *const Node) -> *const c_void {
    // SAFETY: the face's node.
    (unsafe { node(n) }.process() as *const super::Process).cast()
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_failure(n: *const Node, to: Keep, context: *mut c_void) {
    // SAFETY: the face's node.
    keep(to, context, unsafe { node(n) }.failure().as_bytes());
}

macro_rules! with_path {
    ($name:ident, $method:ident) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(n: *const Node, text: *const c_char, size: usize) -> bool {
            // SAFETY: the face's node and string.
            ok(unsafe { node(n).$method(bytes(text, size)) }, |_| {})
        }
    };
}
with_path!(oscairn_worker_host_save_state, save_state);
with_path!(oscairn_worker_host_load_state, load_state);
with_path!(oscairn_worker_host_save_snapshot, save_snapshot);
with_path!(oscairn_worker_host_load_snapshot, load_snapshot);
with_path!(oscairn_worker_host_load_preset, load_preset);

#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_create_effect_context(n: *const Node) -> *mut Node {
    // SAFETY: the face's node.
    match unsafe { node(n) }.create_effect_context() {
        Ok(c) => Box::into_raw(c),
        Err(e) => {
            failed(e);
            std::ptr::null_mut()
        }
    }
}
/// 1 with resources written, 0 for none, -1 failed.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_effect_resources(n: *const Node, out: *mut oscairn_effect_resources_t) -> c_int {
    // SAFETY: the face's node.
    match unsafe { node(n) }.effect_resources() {
        // SAFETY: the caller's.
        Ok(Some(r)) => unsafe {
            *out = r;
            1
        },
        Ok(None) => 0,
        Err(e) => {
            failed(e);
            -1
        }
    }
}
/// As effect_resources.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_declared_memory(n: *const Node, out: *mut oscairn_memory_t) -> c_int {
    // SAFETY: the face's node.
    match unsafe { node(n) }.declared_memory() {
        // SAFETY: the caller's.
        Ok(Some(m)) => unsafe {
            *out = m;
            1
        },
        Ok(None) => 0,
        Err(e) => {
            failed(e);
            -1
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_memory_room(n: *const Node, bytes: u64) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.set_memory_room(bytes), |_| {})
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_active_outputs(n: *const Node, ports: u64) {
    // SAFETY: the face's node.
    unsafe { node(n) }.set_active_outputs(ports);
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_sound_contexts(
    n: *const Node,
    each: Option<unsafe extern "C" fn(*mut c_void, *const oscairn_sound_context_info_t)>,
    context: *mut c_void,
) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.sound_contexts(), |list| {
        for c in &list {
            if let Some(each) = each {
                // SAFETY: the face's callback, given a value alive for the call.
                unsafe { each(context, c) };
            }
        }
    })
}
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oscairn_worker_host_prepare_sound(
    n: *const Node,
    name: *const c_char,
    name_size: usize,
    values: *const oscairn_sound_parameter_t,
    count: u32,
    state: *const c_char,
    state_size: usize,
    preset: *const c_char,
    preset_size: usize,
    sfz: *const c_char,
    sfz_size: usize,
    library: *const c_char,
    library_size: usize,
    directory: *const c_char,
    directory_size: usize,
    id: *mut u32,
) -> bool {
    // SAFETY: the face's node, strings and values.
    let r = unsafe {
        let values = if count == 0 { &[][..] } else { std::slice::from_raw_parts(values, count as usize) };
        node(n).prepare_sound(
            bytes(name, name_size),
            values,
            bytes(state, state_size),
            bytes(preset, preset_size),
            bytes(sfz, sfz_size),
            bytes(library, library_size),
            bytes(directory, directory_size),
        )
    };
    // SAFETY: the caller's.
    ok(r, |v| unsafe { *id = v })
}
/// 1 true, 0 false, -1 failed.
fn tri(r: R<bool>) -> c_int {
    match r {
        Ok(b) => c_int::from(b),
        Err(e) => {
            failed(e);
            -1
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_select_sound(n: *const Node, id: u32, channel: i16) -> c_int {
    // SAFETY: the face's node.
    tri(unsafe { node(n) }.select_sound(id, channel))
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_discard_sound(n: *const Node, id: u32, cut_tail: bool) -> c_int {
    // SAFETY: the face's node.
    tri(unsafe { node(n) }.discard_sound(id, cut_tail))
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_choke_retiring(n: *const Node) -> c_int {
    // SAFETY: the face's node.
    tri(unsafe { node(n) }.choke_retiring())
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_reset(n: *const Node) -> c_int {
    // SAFETY: the face's node.
    tri(unsafe { node(n) }.reset())
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_save_sound(n: *const Node, id: u32, directory: *const c_char, size: usize) -> bool {
    // SAFETY: the face's node and string.
    ok(unsafe { node(n).save_sound(id, bytes(directory, size)) }, |_| {})
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_sound_values(
    n: *const Node,
    id: u32,
    each: Option<unsafe extern "C" fn(*mut c_void, *const oscairn_sound_parameter_t)>,
    context: *mut c_void,
) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.sound_values(id), |list| {
        for v in &list {
            if let Some(each) = each {
                // SAFETY: as sound_contexts.
                unsafe { each(context, v) };
            }
        }
    })
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_prepare_snapshot(n: *const Node, directory: *const c_char, size: usize, ids: *mut u32) -> bool {
    // SAFETY: the face's node and string; ids holds 16.
    ok(unsafe { node(n).prepare_snapshot(bytes(directory, size)) }, |v| unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), ids, 16) })
}
/// The face's AssetResolver (opaque here: its answers come through the calls' answer).
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_assets(n: *const Node, assets: *const oscairn_clap_host::oscairn_clap_assets) {
    // SAFETY: the face's node; the table or null, copied.
    unsafe { node(n) }.set_assets(unsafe { assets.as_ref() }.copied());
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_asset_dependencies(
    n: *const Node,
    each: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize, *const u8, usize, bool)>,
    context: *mut c_void,
) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.asset_dependencies(), |list| {
        for (library, path, sha256, optional) in &list {
            if let Some(each) = each {
                // SAFETY: as sound_contexts.
                unsafe { each(context, library.as_ptr(), library.len(), path.as_ptr(), path.len(), sha256.as_ptr(), sha256.len(), *optional) };
            }
        }
    })
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_has_item_choice(n: *const Node) -> bool {
    // SAFETY: the face's node.
    unsafe { node(n) }.has_item_choice()
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_item(
    n: *const Node,
    picker: *const c_char,
    picker_size: usize,
    type_: *const c_char,
    type_size: usize,
    item: *const oscairn_clap_sys::oscairn_item_t,
) -> bool {
    // SAFETY: the face's node, strings and optional item.
    ok(unsafe { node(n).set_item(bytes(picker, picker_size), bytes(type_, type_size), item.as_ref()) }, |_| {})
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_get_item(
    n: *const Node,
    picker: *const c_char,
    picker_size: usize,
    id: *mut c_char,
    sha256: *mut c_char,
) -> c_int {
    if id.is_null() || sha256.is_null() {
        failed(Error::Invalid("Null output buffer".into()));
        return -1;
    }
    // SAFETY: the face's node, picker string and 65-byte writable id and sha256 buffers.
    match unsafe { node(n).get_item(bytes(picker, picker_size)) } {
        Ok(Some((i, s))) => {
            let copy = |dst: *mut c_char, src: &[u8]| {
                let len = src.len().min(64);
                // SAFETY: dst is a 65-byte writable buffer checked non-null above.
                unsafe {
                    std::ptr::copy_nonoverlapping(src.as_ptr().cast::<c_char>(), dst, len);
                    *dst.add(len) = 0;
                }
            };
            copy(id, &i);
            copy(sha256, &s);
            1
        }
        Ok(None) => 0,
        Err(e) => {
            failed(e);
            -1
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_widget_feed(
    n: *const Node,
    name: *const c_char,
    size: usize,
    known: *const u32,
    revision: *mut u32,
    values: *mut f32,
    count: *mut u32,
) -> c_int {
    // SAFETY: the face's node and name, and its revision or null.
    let feed = unsafe { node(n).widget_feed(bytes(name, size), known.as_ref().copied()) }.ok().flatten();
    // SAFETY: the face's revision, count and OSCAIRN_WIDGET_DATA_MAX_LENGTH floats.
    unsafe { oscairn_clap_host::feed_out(feed, revision, values, count) }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_show_window(n: *const Node, show: bool, title: *const c_char, size: usize) -> bool {
    // SAFETY: the face's node and string.
    ok(unsafe { node(n).show_window(show, bytes(title, size)) }, |_| {})
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_reconfigure(n: *const Node, rate: f64, frames: u32) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.reconfigure(rate, frames), |_| {})
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_parameter_value(n: *const Node, id: u32) -> f64 {
    // SAFETY: the face's node.
    unsafe { node(n) }.parameter_value(id)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_parameter_text(n: *const Node, id: u32, value: f64, to: Keep, context: *mut c_void) -> bool {
    // SAFETY: the face's node.
    ok(unsafe { node(n) }.parameter_text(id, value), |t| keep(to, context, &t))
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_parameter(n: *const Node, id: u32, value: f64) -> bool {
    // SAFETY: the face's node.
    unsafe { node(n) }.set_parameter(id, value)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_send_event(n: *const Node, e: *const Event) -> bool {
    // SAFETY: the face's node and event.
    unsafe { node(n).send_event(&*e) }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_parameter_gesture(n: *const Node, id: u32, begin: bool) -> bool {
    // SAFETY: the face's node.
    unsafe { node(n) }.parameter_gesture(id, begin)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_pop_output(n: *const Node, e: *mut Event) -> bool {
    // SAFETY: the face's node; e the caller's.
    match unsafe { node(n) }.pop_output() {
        Some(x) => {
            // SAFETY: as above.
            unsafe { *e = x };
            true
        }
        None => false,
    }
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_output_events(n: *const Node, count: *mut u32) -> *const Event {
    // SAFETY: the face's node; count the caller's.
    let (events, c) = unsafe { node(n) }.output_events();
    unsafe { *count = c };
    events
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_voice_limits(n: *const Node, limit: u32, contexts: *const oscairn_voice_budget_context_t, count: u32) {
    // SAFETY: the face's node.
    unsafe { node(n) }.set_voice_limits(limit, contexts, count);
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_voice_report(
    n: *const Node,
    cost: *mut f64,
    notes: *mut *const oscairn_voice_budget_note_t,
    count: *mut u32,
) -> u32 {
    // SAFETY: the face's node; the outputs the caller's.
    let (voices, c, list, k) = unsafe { node(n) }.voice_report();
    unsafe {
        *cost = c;
        *notes = list;
        *count = k;
    }
    voices
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_importance_report(n: *const Node, lists: *mut *const oscairn_voice_budget_importance_t) -> u32 {
    // SAFETY: the face's node; lists the caller's.
    let (l, count) = unsafe { node(n) }.importance_report();
    unsafe { *lists = l };
    count
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_rest(n: *const Node, frames: u32) -> bool {
    // SAFETY: the face's node.
    unsafe { node(n) }.rest(frames)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_block_times(n: *const Node, cpu: *mut f32, wait: *mut f32) -> bool {
    // SAFETY: the face's node; the outputs the caller's.
    let t = unsafe { node(n) }.block_times();
    let (c, w) = t.unwrap_or((-1.0, -1.0));
    unsafe {
        *cpu = c;
        *wait = w;
    }
    t.is_some()
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_input_events(n: *const Node, reset: bool, total: *mut u64, largest: *mut u64) {
    // SAFETY: the face's node; the outputs the caller's.
    let (t, l) = unsafe { node(n) }.input_events(reset);
    unsafe {
        *total = t;
        *largest = l;
    }
}
/// statistics(), missedBlocks (late and silent), blockMicroseconds and outputEventDrops, from one place.
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_statistics(n: *const Node, out: *mut oscairn_clap_statistics) {
    // SAFETY: the face's node.
    let n = unsafe { node(n) };
    let s = n.shared();
    let f = |a: &std::sync::atomic::AtomicU64| f64::from_bits(a.load(Relaxed));
    let late = n.late.load(Relaxed);
    let silent = n.silent.load(Relaxed);
    let o = oscairn_clap_statistics {
        blocks: s.blocks.load(SeqCst),
        droppedEvents: s.droppedEvents.load(SeqCst) + n.sysex_drops.load(Relaxed) + n.carry_drops.load(Relaxed),
        processErrors: s.processErrors.load(SeqCst),
        lastMicroseconds: f(&s.lastMicroseconds),
        maximumMicroseconds: f(&s.maximumMicroseconds),
        deadlineMisses: n.deadline_misses(),
        controlSilences: s.controlSilences.load(SeqCst),
        idleBlocks: s.idleBlocks.load(SeqCst),
        restarts: n.process().restarted.load(Relaxed),
        lateBlocks: late,
        silentBlocks: silent,
        allowanceMicroseconds: n.process().budget() as f64 / 1e3,
        busyBlocks: n.busy_blocks.load(Relaxed),
        missPanics: n.miss_panics.load(Relaxed),
        minorFaults: s.minorFaults.load(Relaxed),
        majorFaults: s.majorFaults.load(Relaxed),
        involuntarySwitches: s.involuntarySwitches.load(Relaxed),
        calledBlocks: n.called.load(Relaxed),
        restedBlocks: n.rested.load(Relaxed),
        cpuMicroseconds: f(&s.cpuMicroseconds),
    };
    // SAFETY: the caller's.
    unsafe { *out = o };
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_missed_blocks(n: *const Node) -> u64 {
    // SAFETY: the face's node.
    let n = unsafe { node(n) };
    n.late.load(Relaxed) + n.silent.load(Relaxed)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_block_microseconds(n: *const Node) -> f64 {
    // SAFETY: the face's node.
    f64::from_bits(unsafe { node(n) }.shared().lastMicroseconds.load(Relaxed))
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_output_event_drops(n: *const Node) -> u64 {
    // SAFETY: the face's node.
    unsafe { node(n) }.shared().outputDrops.load(Relaxed)
}

/// process(): the audio thread's workerDeadline (steady ns, 0 for none) and workerDeadlineOnly with it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oscairn_worker_host_process(
    n: *const Node,
    inputs: *const *const f32,
    ni: u32,
    outputs: *const *mut f32,
    no: u32,
    frames: u32,
    events: *const Event,
    count: u32,
    transport: *const clap_event_transport,
    deadline: i64,
    only: bool,
) -> bool {
    // SAFETY: the face's node, on its audio thread.
    let n = unsafe { node(n) };
    n.set_deadline(deadline, only);
    n.process_block(inputs, ni, outputs, no, frames, events, count, transport)
}
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oscairn_worker_host_start_process(
    n: *const Node,
    inputs: *const *const f32,
    ni: u32,
    outputs: *const *mut f32,
    no: u32,
    frames: u32,
    events: *const Event,
    count: u32,
    transport: *const clap_event_transport,
    deadline: i64,
    only: bool,
) -> bool {
    // SAFETY: as process.
    let n = unsafe { node(n) };
    n.set_deadline(deadline, only);
    n.start_process(inputs, ni, outputs, no, frames, events, count, transport)
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_finish_process(n: *const Node, deadline: i64, only: bool) -> bool {
    // SAFETY: as process.
    let n = unsafe { node(n) };
    n.set_deadline(deadline, only);
    n.finish_process()
}
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oscairn_worker_host_start_grouped(
    n: *const Node,
    routes: *const GroupRoute,
    count_routes: u32,
    inputs: *const *const f32,
    ni: u32,
    outputs: *const *mut f32,
    no: u32,
    frames: u32,
    events: *const Event,
    count: u32,
    transport: *const clap_event_transport,
    deadline: i64,
    only: bool,
) -> bool {
    // SAFETY: as process.
    let n = unsafe { node(n) };
    n.set_deadline(deadline, only);
    n.start_grouped(routes, count_routes, inputs, ni, outputs, no, frames, events, count, transport)
}

// ---- The module's free functions ----

#[no_mangle]
pub extern "C" fn oscairn_worker_host_requests() -> u64 {
    super::REQUESTS.load(Relaxed)
}
#[no_mangle]
pub extern "C" fn oscairn_worker_host_failures() -> u64 {
    super::FAILURES.load(Relaxed)
}
/// ReplyBound: this thread's stall bound in milliseconds (0: none); the one before.
#[no_mangle]
pub extern "C" fn oscairn_worker_host_reply_bound(ms: u64) -> u64 {
    super::REPLY_STALL.with(|s| s.replace(ms))
}
#[no_mangle]
pub extern "C" fn oscairn_worker_host_set_service_interval(ms: i64) {
    super::SERVICE_INTERVAL.store(ms, Relaxed);
}
#[no_mangle]
pub extern "C" fn oscairn_worker_host_service_interval() -> i64 {
    super::service_interval_ms()
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_set_plugin_cost(id: *const c_char, size: usize, share: f64) {
    // SAFETY: the caller's string.
    super::set_plugin_cost(unsafe { bytes(id, size) }, share);
}
#[no_mangle]
pub extern "C" fn oscairn_worker_host_check_workers() -> usize {
    super::check_workers()
}
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_prestart(
    program: *const c_char,
    size: usize,
    rate: f64,
    frames: u32,
    memory_limit: u64,
    chain: bool,
    count: usize,
) {
    // SAFETY: the caller's string.
    let program = String::from_utf8_lossy(unsafe { bytes(program, size) }).into_owned();
    super::prestart(&program, rate, frames, memory_limit, chain, count);
}
/// applyMemoryPolicy on Windows: what could not be done goes to `to`.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_apply_memory_policy(oom_score_adj: i32, to: Keep, context: *mut c_void) {
    let missed = crate::worker::sys::apply_memory_policy(oom_score_adj);
    if let Some(to) = to {
        // SAFETY: the caller's callback; our bytes for the call.
        unsafe { to(context, missed.as_ptr(), missed.len()) };
    }
}
#[no_mangle]
pub extern "C" fn oscairn_worker_host_drop_spares() {
    super::drop_spares();
}
/// pluginHosts(): each worker's pid (0 while down), whether pooled, its cost, then each plugin's ID (each_plugin).
#[no_mangle]
pub unsafe extern "C" fn oscairn_worker_host_plugin_hosts(
    each: Option<unsafe extern "C" fn(*mut c_void, i64, bool, f64)>,
    each_plugin: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    context: *mut c_void,
) {
    for p in super::pool::all() {
        let pid = i64::from(p.live_pid());
        let ids: Vec<Vec<u8>> = super::lock(&p.nodes).iter().map(|n| n.get().id().to_vec()).collect();
        let cost = super::cost(&super::lock(&super::pool::HOSTS), &p);
        if let Some(each) = each {
            // SAFETY: the face's callback.
            unsafe { each(context, pid, p.pooled.load(SeqCst), cost) };
        }
        for id in &ids {
            if let Some(each_plugin) = each_plugin {
                // SAFETY: as above.
                unsafe { each_plugin(context, id.as_ptr(), id.len()) };
            }
        }
    }
}
